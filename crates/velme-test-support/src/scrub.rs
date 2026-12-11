//! The provider settings and secrets no test run inherits, shared by `cargo xtask` (which compiles this file into
//! itself, having no dependency on this crate) and the release-mode targets that start the `velme` binary (D-130).

use std::ffi::OsStr;
use std::path::Path;
use std::process::Command;

/// The provider settings never let into a run, so it goes as it does with no key, no provider and no live tests
/// (`delivery/51` AC-QA-02, D-13); every variable ending in `_API_KEY` goes too.
pub const PROVIDER_ENV: [&str; 7] = [
    "VELME_MODEL",
    "VELME_EXTERNAL_URL",
    "VELME_OLLAMA_URL",
    "VELME_EXTERNAL_TOKEN",
    "VELME_SYNTH_RECORD",
    "VELME_SYNTH_SCRIPT",
    "VELME_LIVE_LLM",
];

/// Creates a test subprocess command without ambient Velme secrets (R-SEC-20).
pub fn test_command(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    scrub_secrets(&mut command);
    command
}

fn scrub_secrets(command: &mut Command) {
    let is_secret = |key: &OsStr| key.to_string_lossy().to_ascii_uppercase().starts_with("VELME_SECRET_");
    let explicit: Vec<_> = command
        .get_envs()
        .filter(|(key, _)| is_secret(key))
        .map(|(key, _)| key.to_owned())
        .collect();
    for key in explicit
        .into_iter()
        .chain(std::env::vars_os().map(|(key, _)| key).filter(|key| is_secret(key)))
    {
        command.env_remove(key);
    }
}

/// Removes provider settings and Velme secrets from `command`'s environment, and points the user-level config
/// (`$XDG_CONFIG_HOME`, `%APPDATA%`, and `HOME` for the platform equivalent) at `home`, an empty directory, so a run never
/// reads the developer's own settings (AC-QA-02). The toolchain keeps the homes it had.
pub fn scrub_provider_env(command: &mut Command, home: &Path) {
    scrub_secrets(command);
    let old_home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    for (var, dir) in [("CARGO_HOME", ".cargo"), ("RUSTUP_HOME", ".rustup")] {
        if std::env::var_os(var).is_none()
            && let Some(old) = &old_home
        {
            command.env(var, old.join(dir));
        }
    }
    command
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home)
        .env("APPDATA", home);
    for name in PROVIDER_ENV {
        command.env_remove(name);
    }
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().to_ascii_uppercase().ends_with("_API_KEY") {
            command.env_remove(name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn p6s_gate_c3_test_commands_scrub_velme_secrets() -> std::io::Result<()> {
        const AMBIENT: &str = "VELME_SECRET_P6S_GATE_C3";
        const EXPLICIT: &str = "velme_secret_p6s_gate_c3_other";
        const CONTROL: &str = "VELME_SECRETARY_P6S_GATE_C3";
        const CHILD: &str = "VELME_P6S_GATE_C3_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let module = module_path!().split_once("::").map_or("tests", |(_, module)| module);
            let output = test_command(std::env::current_exe()?)
                .args([
                    "--exact",
                    &format!("{module}::p6s_gate_c3_test_commands_scrub_velme_secrets"),
                ])
                .env(CHILD, "1")
                .env(AMBIENT, "ambient fixture")
                .output()?;
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
            assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
            return Ok(());
        }

        assert_eq!(std::env::var(AMBIENT).as_deref(), Ok("ambient fixture"));
        let mut command = test_command("unused");
        assert!(command.get_envs().any(|(key, value)| key == AMBIENT && value.is_none()));
        command.env(EXPLICIT, "explicit fixture").env(CONTROL, "kept");
        scrub_provider_env(&mut command, Path::new("."));
        assert!(
            command
                .get_envs()
                .any(|(key, value)| key == EXPLICIT && value.is_none())
        );
        assert!(
            command
                .get_envs()
                .any(|(key, value)| key == CONTROL && value == Some(OsStr::new("kept")))
        );
        command.env(AMBIENT, "injected fixture");
        assert!(
            command
                .get_envs()
                .any(|(key, value)| key == AMBIENT && value == Some(OsStr::new("injected fixture")))
        );
        Ok(())
    }
}
