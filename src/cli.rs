//! Command-line interface.

use std::io::Write;
use std::path::PathBuf;
use std::time::Instant;

use clap::{Parser, Subcommand, ValueEnum};

use crate::dataset::{DatasetFile, discover_all, discover_folders, discover_split_map};
use crate::error::{Error, Result};
use crate::index::MAX_THRESHOLD;
use crate::report::{Settings, Summary, render_json, render_text};
use crate::rules::{DEFAULT_HASH_THRESHOLD, Finding, RuleConfig, Severity, audit};
use crate::scan::scan;
use crate::split::{GroupBy, Options as SplitOptions, items_from_records, plan};

#[derive(Debug, Parser)]
#[command(
    name = "dicomaudit",
    version,
    about = "Audit DICOM datasets for train/val/test leakage"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Check a dataset for leakage between splits
    Check(CheckArgs),
    /// Write a split map that keeps linked files in one split
    Split(SplitArgs),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Format {
    Text,
    Json,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum FailOn {
    Error,
    Warning,
    Never,
}

impl FailOn {
    fn as_str(self) -> &'static str {
        match self {
            FailOn::Error => "error",
            FailOn::Warning => "warning",
            FailOn::Never => "never",
        }
    }
}

#[derive(Debug, clap::Args)]
pub struct CheckArgs {
    /// Dataset root; layout is ROOT/SPLIT/**/*.dcm
    pub root: PathBuf,
    /// Only use these split directories (comma separated)
    #[arg(long, value_delimiter = ',', conflicts_with = "split_map")]
    pub splits: Vec<String>,
    /// JSON file mapping relative paths to split names, instead of folder layout
    #[arg(long, value_name = "FILE")]
    pub split_map: Option<PathBuf>,
    #[arg(long, value_enum, default_value = "text")]
    pub format: Format,
    /// Maximum perceptual-hash Hamming distance (0-32) for near-duplicates
    #[arg(
        long,
        default_value_t = DEFAULT_HASH_THRESHOLD,
        value_parser = clap::value_parser!(u32).range(0..=MAX_THRESHOLD as i64)
    )]
    pub hash_threshold: u32,
    /// Skip the pixel near-duplicate check
    #[arg(long)]
    pub no_pixels: bool,
    /// Exit with 1 when a finding of at least this severity exists
    #[arg(long, value_enum, default_value = "error")]
    pub fail_on: FailOn,
    /// Print raw patient identifiers instead of hash prefixes
    #[arg(long)]
    pub show_ids: bool,
}

#[derive(Debug, clap::Args)]
pub struct SplitArgs {
    /// Dataset root; every .dcm file below it is assigned to a split
    pub root: PathBuf,
    /// Share of files per split, in the order of --names
    #[arg(
        long,
        value_delimiter = ',',
        default_values_t = [0.7, 0.15, 0.15],
        value_parser = parse_ratio
    )]
    pub ratios: Vec<f64>,
    /// Split names, in the order of --ratios
    #[arg(long, value_delimiter = ',', default_values_t = ["train".to_string(), "val".to_string(), "test".to_string()])]
    pub names: Vec<String>,
    /// Seed for tie-breaking; the same input and seed give identical output
    #[arg(long, default_value_t = 0)]
    pub seed: u64,
    /// What to keep together
    #[arg(long, value_enum, default_value = "patient")]
    pub group_by: GroupBy,
    /// Write the split map here instead of stdout
    #[arg(long, value_name = "FILE")]
    pub output: Option<PathBuf>,
}

fn parse_ratio(s: &str) -> std::result::Result<f64, String> {
    s.trim()
        .parse::<f64>()
        .map_err(|e| format!("invalid ratio '{s}': {e}"))
}

/// Runs `split`: writes the split map to `out` (or `--output`) and a summary
/// and warnings to `err`. Returns the process exit code.
pub fn run_split(args: &SplitArgs, out: &mut dyn Write, err: &mut dyn Write) -> Result<i32> {
    let files = discover_all(&args.root)?;
    let records = scan(&files, false);
    let (items, unreadable) = items_from_records(&records);
    let opts = SplitOptions {
        names: args.names.clone(),
        ratios: args.ratios.clone(),
        seed: args.seed,
        group_by: args.group_by,
    };
    let plan = plan(&items, &opts)?;
    let mut json = serde_json::to_string_pretty(&plan.assignment)?;
    json.push('\n');
    match &args.output {
        Some(path) => std::fs::write(path, json)?,
        None => out.write_all(json.as_bytes())?,
    }
    if unreadable > 0 {
        writeln!(err, "skipped {unreadable} unreadable file(s)")?;
    }
    if plan.ungrouped > 0 {
        let key = match args.group_by {
            GroupBy::Patient => "PatientID",
            GroupBy::Study => "StudyInstanceUID",
        };
        writeln!(
            err,
            "warning: {} file(s) have no {key}; each was placed on its own",
            plan.ungrouped
        )?;
    }
    for w in &plan.warnings {
        writeln!(err, "warning: {w}")?;
    }
    let counts: Vec<String> = opts
        .names
        .iter()
        .zip(&plan.counts)
        .map(|(n, c)| format!("{n}: {c}"))
        .collect();
    writeln!(
        err,
        "assigned {} files ({})",
        plan.assignment.len(),
        counts.join(", ")
    )?;
    Ok(0)
}

/// Exit code for the findings under the `--fail-on` policy.
pub fn exit_code(findings: &[Finding], fail_on: FailOn) -> i32 {
    let threshold = match fail_on {
        FailOn::Never => return 0,
        FailOn::Error => Severity::Error,
        FailOn::Warning => Severity::Warning,
    };
    i32::from(findings.iter().any(|f| f.severity >= threshold))
}

/// Runs `check`, writes the report to `out`, and returns the process exit code.
pub fn run_check(args: &CheckArgs, out: &mut dyn Write) -> Result<i32> {
    let start = Instant::now();
    let files: Vec<DatasetFile> = match &args.split_map {
        Some(map) => discover_split_map(&args.root, map)?,
        None => discover_folders(&args.root, &args.splits)?,
    };
    let records = scan(&files, !args.no_pixels);
    let cfg = RuleConfig {
        hash_threshold: args.hash_threshold,
        show_ids: args.show_ids,
    };
    let findings = audit(&records, &cfg);
    let summary = Summary::new(&records, &findings);
    match args.format {
        Format::Text => {
            out.write_all(render_text(&summary, &findings, start.elapsed()).as_bytes())?
        }
        Format::Json => {
            let settings = Settings {
                splits: (!args.splits.is_empty()).then(|| args.splits.clone()),
                split_map: args.split_map.is_some(),
                hash_threshold: args.hash_threshold,
                pixels: !args.no_pixels,
                show_ids: args.show_ids,
                fail_on: args.fail_on.as_str().to_string(),
            };
            out.write_all(render_json(&settings, &summary, &findings)?.as_bytes())?;
        }
    }
    Ok(exit_code(&findings, args.fail_on))
}

/// Entry point used by the binary. Returns the exit code.
pub fn main_with_args<I, T>(args: I) -> i32
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    let cli = match Cli::try_parse_from(args) {
        Ok(c) => c,
        // clap prints help/version (exit 0) and usage errors (exit 2) itself.
        Err(e) => {
            let code = e.exit_code();
            let _ = e.print();
            return code;
        }
    };
    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    let result = match &cli.command {
        Command::Check(check) => run_check(check, &mut lock),
        Command::Split(split) => run_split(split, &mut lock, &mut std::io::stderr()),
    };
    match result {
        Ok(code) => code,
        Err(Error::Output(e)) if e.kind() == std::io::ErrorKind::BrokenPipe => 0,
        Err(e) => {
            eprintln!("error: {e}");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(sev: Severity) -> Finding {
        Finding {
            rule: crate::rules::Rule::UnreadableFile,
            severity: sev,
            message: String::new(),
            files: vec![],
            splits: vec![],
            key: None,
        }
    }

    #[test]
    fn fail_on_matrix() {
        let none: Vec<Finding> = vec![];
        let info = vec![f(Severity::Info)];
        let warn = vec![f(Severity::Warning)];
        let err = vec![f(Severity::Error), f(Severity::Info)];
        let cases = [
            (&none, [0, 0, 0]),
            (&info, [0, 0, 0]),
            (&warn, [0, 1, 0]),
            (&err, [1, 1, 0]),
        ];
        for (findings, [e, w, n]) in cases {
            assert_eq!(exit_code(findings, FailOn::Error), e);
            assert_eq!(exit_code(findings, FailOn::Warning), w);
            assert_eq!(exit_code(findings, FailOn::Never), n);
        }
    }

    #[test]
    fn parses_arguments() {
        let cli = Cli::try_parse_from([
            "dicomaudit",
            "check",
            "data",
            "--splits",
            "train,val",
            "--hash-threshold",
            "5",
            "--no-pixels",
            "--fail-on",
            "warning",
            "--format",
            "json",
        ])
        .unwrap();
        let Command::Check(c) = cli.command else {
            panic!("expected check");
        };
        assert_eq!(c.splits, vec!["train", "val"]);
        assert_eq!(c.hash_threshold, 5);
        assert!(c.no_pixels);
        assert_eq!(c.fail_on, FailOn::Warning);
        assert_eq!(c.format, Format::Json);
    }

    #[test]
    fn parses_split_arguments() {
        let cli = Cli::try_parse_from(["dicomaudit", "split", "d"]).unwrap();
        let Command::Split(s) = cli.command else {
            panic!("expected split");
        };
        assert_eq!(s.ratios, vec![0.7, 0.15, 0.15]);
        assert_eq!(s.names, vec!["train", "val", "test"]);
        assert_eq!(s.seed, 0);
        assert_eq!(s.group_by, GroupBy::Patient);
        let cli = Cli::try_parse_from([
            "dicomaudit",
            "split",
            "d",
            "--ratios",
            "1,1",
            "--names",
            "a,b",
            "--seed",
            "7",
            "--group-by",
            "study",
            "--output",
            "o.json",
        ])
        .unwrap();
        let Command::Split(s) = cli.command else {
            panic!("expected split");
        };
        assert_eq!(s.ratios, vec![1.0, 1.0]);
        assert_eq!(s.group_by, GroupBy::Study);
        assert!(Cli::try_parse_from(["dicomaudit", "split", "d", "--ratios", "x"]).is_err());
    }

    #[test]
    fn rejects_bad_arguments() {
        assert!(
            Cli::try_parse_from(["dicomaudit", "check", "d", "--hash-threshold", "33"]).is_err()
        );
        assert!(
            Cli::try_parse_from([
                "dicomaudit",
                "check",
                "d",
                "--splits",
                "a",
                "--split-map",
                "m"
            ])
            .is_err()
        );
        assert!(Cli::try_parse_from(["dicomaudit", "check"]).is_err());
        assert!(Cli::try_parse_from(["dicomaudit", "check", "d", "--fail-on", "bogus"]).is_err());
    }
}
