//! Multi-site management (`sites`) and diagnostics (`doctor`) commands.

mod doctor;
mod manage;

#[allow(unused_imports)]
pub(super) use doctor::{
    cmd_doctor, config_dir_source, doctor_report, env_credentials_report, tls_report,
    tls_roots_line, DoctorFacts,
};
pub(super) use manage::cmd_sites;
