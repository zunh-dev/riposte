//! Binary entrypoint wiring CLI commands and the terminal dashboard.

use std::io::{self, Write};
use std::process::ExitCode;

// Reference workspace crates so the dependency boundary stays verified from day one.
use riposte_app as _;
use riposte_core as _;
use riposte_tui as _;

fn main() -> ExitCode {
    let mut stdout = io::stdout().lock();
    let _ = writeln!(stdout, "riposte {}", env!("CARGO_PKG_VERSION"));
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    #[test]
    fn workspace_compiles_with_expected_package_name() {
        assert_eq!(env!("CARGO_PKG_NAME"), "riposte");
    }
}
