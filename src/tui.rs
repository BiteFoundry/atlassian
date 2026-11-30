//! Native-grade Atlassian TUI entry shell (`jira` / `confluence` / `conf`):
//! delegates terminal lifecycle, event batching, frame pacing, paste-burst coalescing,
//! and pixel-layer reconciliation to `bitefoundry-tui-chrome` and `bitefoundry-media`.

mod input;
mod pixel;
#[cfg(test)]
mod tests;

use std::{
    borrow::Cow,
    io::{self, BufWriter, Stdout, Write},
    time::{Duration, Instant},
};

use anyhow::Result;
use bitefoundry_media::pixel_layer::{
    flush_kitty_cleanup_if_used, reconcile_and_emit_pixels, PixelLayerTracker,
};
use bitefoundry_tui_chrome::{
    install_panic_hook, is_safe_terminal_area, mark_always_update_rects, next_loop_deadline,
    refresh_cell_px_paused, register_panic_cleanup, run_with_suspended_tui, EventReader,
    FramePacer, SyncGuard, TermEventBacklog, TerminalGuard, TerminalOptions, BATCH_EVENT_CAP,
    BATCH_TIME_CAP, WHICH_KEY_TIMEOUT,
};
use ratatui::{
    backend::CrosstermBackend,
    crossterm::event::Event as CrosstermEvent,
    layout::{Position, Rect},
    Terminal,
};
use tokio::sync::mpsc;

use crate::{
    atlassian::AtlassianClient,
    auth::AuthManager,
    config::{AppConfig, Persona},
    img_preview::{self, ImageProtocolPreference, TerminalGraphicsCaps},
    models::CoreEvent,
    storage::Storage,
    sync::{self, SyncCommand},
    ui::{
        self, action,
        app::{AppState, UiMsg, UiState},
        keymap::Action,
        overlays::Overlay,
        text_edit,
    },
};

use input::{
    apply_external_edit_result, collect_paste_burst_or_single, flush_pending_terminal_io,
    handle_terminal_event, LayoutSnapshot, TermEventOutcome,
};
use pixel::{build_desired_pixels, resolve_pixel_payload, PixelPreviewRuntime};

const SPINNER_TICK_INTERVAL: Duration = Duration::from_millis(120);

type TerminalSession = (
    TerminalGuard,
    Terminal<CrosstermBackend<BufWriter<Stdout>>>,
    TerminalGraphicsCaps,
);

fn cleanup_kitty_on_panic() {
    let mut stdout = io::stdout();
    let _ = flush_kitty_cleanup_if_used(&mut stdout, false);
}

fn enter_terminal(image_pref: ImageProtocolPreference) -> Result<TerminalSession> {
    register_panic_cleanup(cleanup_kitty_on_panic);
    install_panic_hook();

    // Enter raw mode & alternate screen without mouse capture yet so Windows ConPTY
    // snapshots the original shell mode before probing graphics & cell pixel dimensions.
    let guard = TerminalGuard::enter_with_options(TerminalOptions {
        mouse: false,
        bracketed_paste: cfg!(not(windows)),
        focus_change: true,
        keyboard_enhancement: true,
    })?;
    let graphics_caps = img_preview::probe_terminal_graphics_caps(image_pref);
    guard.set_mouse_capture(true)?;

    let backend = CrosstermBackend::new(BufWriter::with_capacity(64 * 1024, io::stdout()));
    let mut terminal = Terminal::new(backend)?;
    terminal.hide_cursor()?;
    terminal.clear()?;

    Ok((guard, terminal, graphics_caps))
}

fn has_active_spinner(app: &AppState, ui: &UiState) -> bool {
    app.syncing || ui.tasks.first_running().is_some()
}

#[cfg(test)]
fn next_ui_deadline(app: &AppState, ui: &UiState, now: Instant) -> Option<Instant> {
    next_loop_deadline(
        has_active_spinner(app, ui),
        SPINNER_TICK_INTERVAL,
        ui.toasts.next_expiry(),
        ui.leader.map(|l| l.expiry(WHICH_KEY_TIMEOUT)),
        None,
        None,
        now,
    )
}

fn draw_frame(
    terminal: &mut Terminal<CrosstermBackend<BufWriter<Stdout>>>,
    app: &mut AppState,
    ui: &mut UiState,
    pixel_tracker: &mut PixelLayerTracker,
    pixel_rt: &mut PixelPreviewRuntime,
) -> Result<()> {
    let size = terminal.size()?;
    if !is_safe_terminal_area(Rect::new(0, 0, size.width, size.height)) {
        return Ok(());
    }

    pixel_rt.sync_overlay_state(app, ui);
    ui::doc_view::bump_section_render_frame();

    let sync_guard = SyncGuard::begin()?;
    let draw_res: Result<()> = (|| {
        terminal.autoresize()?;
        let (frame_area, cursor_pos) = {
            let mut frame = terminal.get_frame();
            let area = frame.area();
            let cursor = ui::draw(&mut frame, app, ui);
            (area, cursor)
        };

        let (desired, inline_payloads) = build_desired_pixels(frame_area, app, ui);
        let term_size = (ui.term_width, ui.term_height);
        let cursor_set_in_apply = desired.is_empty();
        let apply_cursor = cursor_set_in_apply
            .then_some(cursor_pos)
            .flatten()
            .map(|(cx, cy)| Position::new(cx, cy));

        terminal.backend_mut().flush()?;
        let mut stdout = io::stdout();
        let outcome = reconcile_and_emit_pixels(
            pixel_tracker,
            &mut stdout,
            &desired,
            term_size,
            |_, plan| {
                if plan.erase_and_redraw {
                    mark_always_update_rects(terminal.current_buffer_mut(), &plan.erase_rects);
                }
                let completed = terminal.apply_buffer_with_cursor(apply_cursor)?;
                if ui.drag_selection.is_pending()
                    || ui.drag_selection.is_active()
                    || ui.last_frame_buf.is_none()
                {
                    ui.last_frame_buf = Some(completed.buffer.clone());
                }
                terminal.backend_mut().flush()
            },
            |idx, graphic| {
                if let Some(Some(p)) = inline_payloads.get(idx) {
                    Some(Cow::Borrowed(p.as_str()))
                } else {
                    resolve_pixel_payload(&graphic.cache_key, app)
                }
            },
        )?;

        let active = outcome
            .committed
            .first()
            .map(|g| (g.cache_key.clone(), g.rect, g.protocol));
        pixel_rt.set_active_pixel_graphic(ui, active);

        if outcome.plan.emit_desired || !cursor_set_in_apply {
            if let Some((cx, cy)) = cursor_pos {
                let _ = terminal.show_cursor();
                let _ = terminal.set_cursor_position((cx, cy));
            } else {
                let _ = terminal.hide_cursor();
            }
        }
        terminal.backend_mut().flush()?;
        Ok(())
    })();

    let _ = terminal.backend_mut().flush();
    let finish_res = sync_guard.finish();
    draw_res?;
    finish_res?;
    Ok(())
}

pub async fn run(
    config: AppConfig,
    auth: AuthManager,
    client: AtlassianClient,
    storage: Storage,
) -> Result<()> {
    run_with_persona(config, Persona::detect(), auth, client, storage).await
}

pub async fn run_with_persona(
    config: AppConfig,
    persona: Persona,
    auth: AuthManager,
    client: AtlassianClient,
    storage: Storage,
) -> Result<()> {
    run_with_persona_and_theme(config, persona, auth, client, storage, None).await
}

pub async fn run_with_persona_and_theme(
    config: AppConfig,
    persona: Persona,
    auth: AuthManager,
    client: AtlassianClient,
    storage: Storage,
    theme_override: Option<String>,
) -> Result<()> {
    run_with_persona_and_options(
        config,
        persona,
        auth,
        client,
        storage,
        theme_override,
        false,
    )
    .await
}

pub async fn run_with_persona_and_options(
    config: AppConfig,
    persona: Persona,
    auth: AuthManager,
    client: AtlassianClient,
    storage: Storage,
    theme_override: Option<String>,
    no_nerd_fonts: bool,
) -> Result<()> {
    let (core_tx, mut core_rx) = mpsc::unbounded_channel::<CoreEvent>();
    let (ui_tx, mut ui_rx) = mpsc::unbounded_channel::<UiMsg>();

    let sync_ctrl = match crate::atlassian::SiteClientPool::from_config(&config) {
        Ok(pool) if pool.enabled_clients().len() > 1 => {
            let targets = sync::sync_targets(&pool);
            sync::spawn_multi_site_sync_engine(
                config.clone(),
                targets,
                storage.clone(),
                sync::DEFAULT_MULTI_SITE_CONCURRENCY,
                core_tx,
            )
        }
        _ => sync::spawn_sync_engine(config.clone(), client.clone(), storage.clone(), core_tx),
    };

    let mut ui = UiState::from_config_with_options(&config, persona, no_nerd_fonts);
    ui.theme = ui::theme::Theme::resolve_theme(
        config.theme,
        config.theme_name.as_deref(),
        theme_override.as_deref(),
        &crate::config::config_dir(),
    );
    let mut app = AppState::new_with_persona(
        config,
        persona,
        auth,
        client,
        storage,
        sync_ctrl.clone(),
        ui_tx,
    );
    app.cli_theme_override = theme_override;
    app.load_cached_initial();
    app.apply_default_selection(&mut ui);
    app.spawn_bootstrap(&mut ui);
    app.sync_open_item_watch(&ui);

    let (mut guard, mut terminal, graphics_caps) = enter_terminal(app.config.image_protocol)?;
    let mut pixel_tracker = PixelLayerTracker::new();

    ui.graphics_caps = graphics_caps;
    let mut pixel_rt = PixelPreviewRuntime::new(graphics_caps);

    let (term_ev_tx, mut term_ev_rx) = mpsc::unbounded_channel::<CrosstermEvent>();
    let event_reader = EventReader::spawn(move |ev| term_ev_tx.send(ev).is_ok())?;
    let mut pacer = FramePacer::default();
    let mut dirty = true;
    let mut force_immediate_draw = true;
    let mut next_spinner_at: Option<Instant> = None;
    let mut backlog = TermEventBacklog::new();

    loop {
        if let Some((target, initial)) = ui.editor_request.take() {
            pixel_rt.clear_graphics_before_suspend(&mut terminal, &mut ui, &mut pixel_tracker);
            let result =
                run_with_suspended_tui(&mut terminal, &mut guard, Some(&event_reader), || {
                    text_edit::external_edit(&initial)
                        .map_err(|err| io::Error::other(err.to_string()))
                });
            let _ = guard.set_mouse_capture(ui.hover.capture_enabled);
            dirty = true;
            force_immediate_draw = true;
            match result {
                Ok(edited) => {
                    apply_external_edit_result(&mut ui, target, edited);
                    ui.success("Updated content from external editor");
                }
                Err(err) => ui.error(format!("Failed to launch external editor: {err}")),
            }
        }

        if dirty {
            let now = Instant::now();
            if force_immediate_draw || pacer.next_render_delay(now).is_none() {
                app.sync_open_item_watch(&ui);
                draw_frame(
                    &mut terminal,
                    &mut app,
                    &mut ui,
                    &mut pixel_tracker,
                    &mut pixel_rt,
                )?;
                pacer.mark_rendered(Instant::now());
                dirty = false;
                force_immediate_draw = false;
            }
        }

        let mut should_quit = false;
        let mut needs_immediate_redraw = false;
        let mut needs_resize_probe = false;
        if backlog.is_empty() {
            let now = Instant::now();
            if !has_active_spinner(&app, &ui) {
                next_spinner_at = None;
            } else if next_spinner_at.is_none() {
                next_spinner_at = Some(now + SPINNER_TICK_INTERVAL);
            }
            let wake_deadline = next_loop_deadline(
                false,
                Duration::ZERO,
                ui.toasts.next_expiry(),
                ui.leader.map(|l| l.expiry(WHICH_KEY_TIMEOUT)),
                dirty.then(|| pacer.next_render_deadline(now)).flatten(),
                next_spinner_at,
                now,
            );

            tokio::select! {
                () = async {
                    match wake_deadline {
                        Some(d) => tokio::time::sleep_until(tokio::time::Instant::from_std(d)).await,
                        None => std::future::pending::<()>().await,
                    }
                } => {
                    let tick_now = Instant::now();
                    if ui.toasts.tick(tick_now) {
                        dirty = true;
                    }
                    if ui.leader.is_some_and(|l| l.is_expired(tick_now, WHICH_KEY_TIMEOUT)) {
                        ui.leader = None;
                        dirty = true;
                    }
                    if has_active_spinner(&app, &ui) {
                        if next_spinner_at.is_none_or(|at| tick_now >= at) {
                            next_spinner_at = Some(tick_now + SPINNER_TICK_INTERVAL);
                            dirty = true;
                        }
                    } else {
                        next_spinner_at = None;
                    }
                }
                maybe_core = core_rx.recv() => match maybe_core {
                    Some(ev) => {
                        let before = LayoutSnapshot::capture(&ui);
                        app.handle_core_event(&mut ui, ev);
                        dirty = true;
                        needs_immediate_redraw |= LayoutSnapshot::capture(&ui) != before;
                    }
                    None => should_quit = true,
                },
                maybe_ui = ui_rx.recv() => if let Some(msg) = maybe_ui {
                    let before = LayoutSnapshot::capture(&ui);
                    app.handle_ui_msg(&mut ui, msg);
                    dirty = true;
                    needs_immediate_redraw |= LayoutSnapshot::capture(&ui) != before;
                },
                maybe_px = pixel_rt.pixel_rx.recv() => if let Some(msg) = maybe_px {
                    pixel_rt.handle_pixel_msg(&mut app, &mut ui, msg);
                    dirty = true;
                },
                maybe_ev = term_ev_rx.recv() => match maybe_ev {
                    Some(ev) => backlog.push(ev),
                    None => should_quit = true,
                },
            }
        }
        if should_quit {
            break;
        }

        let batch_start = Instant::now();
        let mut drained = 0usize;
        while drained < BATCH_EVENT_CAP
            && batch_start.elapsed() < BATCH_TIME_CAP
            && ui.editor_request.is_none()
            && !needs_immediate_redraw
        {
            while drained < BATCH_EVENT_CAP && batch_start.elapsed() < BATCH_TIME_CAP {
                match core_rx.try_recv() {
                    Ok(ev) => {
                        let before = LayoutSnapshot::capture(&ui);
                        app.handle_core_event(&mut ui, ev);
                        dirty = true;
                        drained += 1;
                        if LayoutSnapshot::capture(&ui) != before {
                            needs_immediate_redraw = true;
                            break;
                        }
                    }
                    Err(mpsc::error::TryRecvError::Disconnected) => {
                        should_quit = true;
                        break;
                    }
                    Err(mpsc::error::TryRecvError::Empty) => break,
                }
            }
            if should_quit || needs_immediate_redraw {
                break;
            }
            while drained < BATCH_EVENT_CAP && batch_start.elapsed() < BATCH_TIME_CAP {
                match ui_rx.try_recv() {
                    Ok(msg) => {
                        let before = LayoutSnapshot::capture(&ui);
                        app.handle_ui_msg(&mut ui, msg);
                        dirty = true;
                        drained += 1;
                        if LayoutSnapshot::capture(&ui) != before {
                            needs_immediate_redraw = true;
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            if needs_immediate_redraw {
                break;
            }
            while drained < BATCH_EVENT_CAP && batch_start.elapsed() < BATCH_TIME_CAP {
                match pixel_rt.pixel_rx.try_recv() {
                    Ok(msg) => {
                        pixel_rt.handle_pixel_msg(&mut app, &mut ui, msg);
                        dirty = true;
                        drained += 1;
                    }
                    Err(_) => break,
                }
            }
            while backlog.len() < BATCH_EVENT_CAP {
                match term_ev_rx.try_recv() {
                    Ok(ev) => backlog.push(ev),
                    Err(mpsc::error::TryRecvError::Disconnected) => {
                        should_quit = true;
                        break;
                    }
                    Err(mpsc::error::TryRecvError::Empty) => break,
                }
            }
            let remaining = BATCH_EVENT_CAP.saturating_sub(drained);
            let time_left = BATCH_TIME_CAP.saturating_sub(batch_start.elapsed());
            let batch = backlog.drain_batch(remaining, time_left);
            if batch.is_empty() {
                break;
            }
            for raw_ev in batch {
                let expanded = collect_paste_burst_or_single(
                    raw_ev,
                    guard.bracketed_paste_enabled(),
                    &mut backlog,
                    &mut term_ev_rx,
                );
                for ev in expanded {
                    if ui.editor_request.is_some() {
                        backlog.push(ev);
                        break;
                    }
                    drained += 1;
                    let outcome =
                        handle_terminal_event(ev, &mut app, &mut ui, &mut pixel_rt, &mut dirty);
                    flush_pending_terminal_io(&guard, &mut ui);
                    match outcome {
                        TermEventOutcome::Quit => {
                            should_quit = true;
                            break;
                        }
                        TermEventOutcome::RedrawNow => {
                            needs_immediate_redraw = true;
                            break;
                        }
                        TermEventOutcome::Resized => {
                            needs_immediate_redraw = true;
                            needs_resize_probe = true;
                            break;
                        }
                        TermEventOutcome::Continue => {}
                    }
                }
                if should_quit || needs_immediate_redraw || ui.editor_request.is_some() {
                    break;
                }
            }
        }

        if needs_immediate_redraw {
            force_immediate_draw = true;
        }
        if should_quit {
            break;
        }
        if needs_resize_probe {
            let reader_opt = cfg!(windows).then_some(&event_reader);
            refresh_cell_px_paused(reader_opt, &guard, || {
                let _ = img_preview::refresh_cell_pixel_size(&mut pixel_rt.graphics_caps);
            });
            ui.graphics_caps = pixel_rt.graphics_caps;
            if let Some(Overlay::ImagePreview(ov)) = ui.overlays.last_mut() {
                ov.apply_graphics_caps(pixel_rt.graphics_caps);
                let _ = action::dispatch(Action::LoadPreviewImage, &mut app, &mut ui);
                pixel_rt.sync_overlay_state(&mut app, &mut ui);
            }
            force_immediate_draw = true;
        }
    }

    app.html_server.shutdown();
    let _ = sync_ctrl.request(SyncCommand::Shutdown);
    event_reader.pause();
    drop(event_reader);
    drop(guard);
    Ok(())
}
