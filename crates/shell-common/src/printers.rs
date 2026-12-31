//! Printers in quick settings (P-ST-10 subset of #362): the printers
//! CUPS knows and their queues, in the tile and its menu. Everything
//! that manages a printer (add, remove, default, options, jobs, test
//! page) is GNOME Settings' printers panel, which this module opens.
//!
//! `printers_menu.rs` renders the tile subtitle and one row per printer.
//! Runa's shell includes this file by path, so it uses no GTK. The IPP codec, HTTP transport and [`CupsClient`] are `tuna-ipp`.
//!
//! CUPS I/O runs on worker threads under `tuna-ipp`'s deadlines, so an
//! absent or stuck daemon cannot block the UI thread. A missing daemon
//! renders as GNOME's "No Print Service".

use std::time::Duration;

pub use tuna_ipp::{CupsClient, CupsError, PrintJob, Printer, Snapshot};

// ---------------------------------------------------------------------------
// Panel
// ---------------------------------------------------------------------------

/// Open GNOME Settings on its printers panel.
pub fn open_printers_settings() {
    let _ = std::process::Command::new("gnome-control-center")
        .arg("printers")
        .spawn();
}

// ---------------------------------------------------------------------------
// Quick-settings menu
// ---------------------------------------------------------------------------

/// The menu drains poll results every tick but re-reads CUPS only every
/// [`TILE_POLL_TICKS`] ticks, so rows and subtitle settle within a
/// second of a state change without polling the daemon every second.
/// It ticks only while its tile is on screen (quick settings open): a
/// hidden tile neither wakes the shell nor queries CUPS (#1542), and
/// showing it re-reads at once.
pub const TILE_TICK: Duration = Duration::from_secs(1);
pub const TILE_POLL_TICKS: u64 = 5;

/// The tile's subtitle for one poll result: the active queue depth when
/// jobs are running, else the printer (or its count), else the honest
/// absence. Failures show the error's short label ("No Print Service",
/// "Authentication Required", ...), matching the panel.
pub fn tile_subtitle(result: &Result<Snapshot, CupsError>) -> String {
    match result {
        Err(e) => e.title().to_string(),
        Ok(snapshot) => {
            let jobs: usize = snapshot
                .entries
                .iter()
                .map(|e| e.jobs.iter().filter(|j| j.state.is_active()).count())
                .sum();
            if jobs > 0 {
                if jobs == 1 {
                    "1 Job".to_string()
                } else {
                    format!("{jobs} Jobs")
                }
            } else {
                match snapshot.entries.as_slice() {
                    [] => "No Printers".to_string(),
                    [entry] => entry.printer.name.clone(),
                    entries => {
                        let count = entries.len();
                        format!("{count} Printers")
                    }
                }
            }
        }
    }
}

/// Compact row label for one printer: name, default mark, status and
/// active queue depth, e.g. "OfficeJet Pro (Default) — Ready — 1 Job".
pub fn row_label(printer: &Printer, jobs: &[PrintJob]) -> String {
    let mut label = printer.name.clone();
    if printer.is_default {
        label.push_str(" (Default)");
    }
    label.push_str(" — ");
    label.push_str(printer.state.label(printer.accepting_jobs));
    let active = jobs.iter().filter(|j| j.state.is_active()).count();
    if active > 0 {
        if active == 1 {
            label.push_str(" — 1 Job");
        } else {
            label.push_str(&format!(" — {active} Jobs"));
        }
    }
    label
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuna_ipp::{
        CupsErrorKind, IppAttr, IppValue, PrinterEntry, PrinterState, TAG_BOOLEAN, TAG_ENUM,
        TAG_INTEGER, TAG_NAME,
    };

    fn printer_attrs() -> Vec<IppAttr> {
        vec![
            IppAttr {
                name: "printer-name".into(),
                tag: TAG_NAME,
                values: vec![IppValue::Text("Office".into())],
            },
            IppAttr {
                name: "printer-state".into(),
                tag: TAG_ENUM,
                values: vec![IppValue::Enum(5)],
            },
            IppAttr {
                name: "printer-is-accepting-jobs".into(),
                tag: TAG_BOOLEAN,
                values: vec![IppValue::Boolean(false)],
            },
        ]
    }

    fn subtitle_job(state: i32) -> PrintJob {
        PrintJob::from_attrs(&[
            IppAttr {
                name: "job-id".into(),
                tag: TAG_INTEGER,
                values: vec![IppValue::Integer(42)],
            },
            IppAttr {
                name: "job-state".into(),
                tag: TAG_ENUM,
                values: vec![IppValue::Enum(state)],
            },
        ])
        .expect("job")
    }

    fn subtitle_error(kind: CupsErrorKind) -> Result<Snapshot, CupsError> {
        Err(CupsError {
            kind,
            message: String::new(),
        })
    }

    #[test]
    fn tile_subtitle_names_queue_printer_or_absence() {
        assert_eq!(
            tile_subtitle(&subtitle_error(CupsErrorKind::NoPrintService)),
            "No Print Service"
        );
        assert_eq!(
            tile_subtitle(&subtitle_error(CupsErrorKind::AuthRequired)),
            "Authentication Required"
        );
        assert_eq!(tile_subtitle(&Ok(Snapshot::default())), "No Printers");
        let office = Printer::from_attrs(&printer_attrs()).expect("printer");
        let one = Snapshot {
            entries: vec![PrinterEntry {
                printer: office.clone(),
                jobs: Vec::new(),
            }],
        };
        assert_eq!(tile_subtitle(&Ok(one)), "Office");
        let mut lab = office.clone();
        lab.name = "Lab".to_string();
        let two = Snapshot {
            entries: vec![
                PrinterEntry {
                    printer: office.clone(),
                    jobs: Vec::new(),
                },
                PrinterEntry {
                    printer: lab,
                    jobs: Vec::new(),
                },
            ],
        };
        assert_eq!(tile_subtitle(&Ok(two)), "2 Printers");
        let queued = Snapshot {
            entries: vec![PrinterEntry {
                printer: office,
                jobs: vec![subtitle_job(5)],
            }],
        };
        assert_eq!(tile_subtitle(&Ok(queued)), "1 Job");
        let done = Snapshot {
            entries: vec![PrinterEntry {
                printer: Printer::from_attrs(&printer_attrs()).expect("printer"),
                jobs: vec![subtitle_job(9)],
            }],
        };
        assert_eq!(tile_subtitle(&Ok(done)), "Office");
    }

    #[test]
    fn row_label_names_printer_status_and_jobs() {
        let office = Printer::from_attrs(&printer_attrs()).expect("printer");
        assert_eq!(row_label(&office, &[]), "Office — Stopped");
        let mut default = office.clone();
        default.is_default = true;
        default.state = PrinterState::Ready;
        default.accepting_jobs = true;
        assert_eq!(
            row_label(&default, &[subtitle_job(5)]),
            "Office (Default) — Ready — 1 Job"
        );
        assert_eq!(
            row_label(&default, &[subtitle_job(5), subtitle_job(3)]),
            "Office (Default) — Ready — 2 Jobs"
        );
        assert_eq!(
            row_label(&default, &[subtitle_job(9)]),
            "Office (Default) — Ready"
        );
    }
}
