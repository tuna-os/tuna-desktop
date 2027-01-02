//! Measures what a real OneDrive does with a conditional write (ADR 0020,
//! slice 5, sub-slice 3), in a scratch folder that it creates.
//!
//! ```text
//! onedrive-write-probe SCRATCH_FOLDER [GRAPH_URL] < token-file
//! ```
//!
//! It reads the access token from standard input, so that it is in no argument
//! or environment, and prints each case's statuses and the content that
//! remained. Run it on a personal and a business account. It writes to files
//! named `probe-*.txt` in the scratch folder, which must be one that nothing
//! else uses.

use std::io::Read;
use std::process::ExitCode;

use tuna_clouddrive::onedrive::Probe;
use zeroize::Zeroizing;

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let Some(scratch) = args.next() else {
        eprintln!("usage: onedrive-write-probe SCRATCH_FOLDER [GRAPH_URL] < token-file");
        return ExitCode::from(2);
    };
    let graph = args
        .next()
        .unwrap_or_else(|| "https://graph.microsoft.com/v1.0".to_owned());
    let mut token = Zeroizing::new(String::new());
    if std::io::stdin().read_to_string(&mut token).is_err() {
        eprintln!("the token could not be read from standard input");
        return ExitCode::FAILURE;
    }
    let token = Zeroizing::new(token.trim().to_owned());
    let probe = match Probe::new(&graph, Box::new(move || Some(token.clone()))) {
        Ok(probe) => probe,
        Err(error) => {
            eprintln!("{error:?}");
            return ExitCode::FAILURE;
        }
    };
    match probe.run(&scratch) {
        Ok(report) => {
            report
                .iter()
                .for_each(|measurement| println!("{measurement}"));
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("the probe stopped: {error}");
            ExitCode::FAILURE
        }
    }
}
