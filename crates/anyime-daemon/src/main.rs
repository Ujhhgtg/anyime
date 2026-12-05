mod cloud_worker;
mod server;
mod state;

use std::{io, path::PathBuf};

use anyime_core::{ImeEngine, SearchOptions};
use anyime_engine_wetype::{
    WeType,
    lightgbm::{FEATURE_COUNT, Models},
};
use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "anyime-daemon",
    version,
    about = "AnyIME Unix socket IPC daemon and WeType diagnostic tools"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run the Unix socket IPC daemon (default when no subcommand is specified).
    Serve,
    /// Look up candidates directly from a WeType dictionary directory.
    Lookup {
        /// Directory containing imported WeType .bin assets.
        data_dir: PathBuf,
        /// Lowercase Pinyin query string.
        pinyin: String,
        /// Convert output candidates to Traditional Chinese.
        #[arg(long)]
        traditional: bool,
        /// Maximum number of candidates to return.
        #[arg(long, default_value_t = 30)]
        limit: usize,
    },
    /// Verify every trie key and record in bwcn.bin.
    VerifyLexicon {
        /// Directory containing imported WeType .bin assets.
        data_dir: PathBuf,
    },
    /// Verify mdltr.bin LightGBM forests against reference fixture vectors.
    VerifyLtr {
        /// Path to mdltr.bin.
        path: PathBuf,
    },
    /// Query WeType cloud candidates directly for a Pinyin string.
    CloudProbe {
        /// Path to the persistent registration state JSON file.
        state_file: PathBuf,
        /// Lowercase Pinyin query string.
        pinyin: String,
    },
}

fn main() -> io::Result<()> {
    let cli = Cli::parse();
    match cli.command.unwrap_or(Command::Serve) {
        Command::Serve => server::serve(),
        Command::Lookup {
            data_dir,
            pinyin,
            traditional,
            limit,
        } => {
            let engine = WeType::load(data_dir)?;
            let options = SearchOptions {
                traditional,
                limit,
                ..SearchOptions::default()
            };
            let candidates = engine.search(&pinyin, &options);
            println!("{}", serde_json::to_string_pretty(&candidates)?);
            Ok(())
        }
        Command::VerifyLexicon { data_dir } => {
            let (keys, unreadable, words) = WeType::load(data_dir)?.verify_lexicon();
            println!("{keys} trie keys, {words} words, {unreadable} unreadable keys");
            if unreadable == 0 {
                Ok(())
            } else {
                Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unreadable WeType lexicon records",
                ))
            }
        }
        Command::CloudProbe { state_file, pinyin } => {
            let mut client = anyime_engine_wetype::cloud::CloudClient::new(state_file)
                .map_err(io::Error::other)?;
            let candidates = client.search(&pinyin).map_err(io::Error::other)?;
            println!("{}", serde_json::to_string_pretty(&candidates)?);
            Ok(())
        }
        Command::VerifyLtr { path } => {
            let models = Models::parse(&std::fs::read(path)?)?;
            let counts = models.tree_counts();
            let fixtures = [
                [0.0; FEATURE_COUNT],
                [1.0; FEATURE_COUNT],
                [f64::NAN; FEATURE_COUNT],
                std::array::from_fn(|i| f64::from((((i * 37) % 97) as f32 - 50.0) / 7.0)),
            ];
            println!("Forests: {counts:?}");
            for model in 0..counts.len() {
                let scores: Option<Vec<_>> = fixtures
                    .iter()
                    .map(|input| models.predict(model, input))
                    .collect();
                let scores = scores.ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "invalid LightGBM tree")
                })?;
                println!("{model}: {scores:?}");
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_defaults_to_serve_and_parses_subcommands() {
        assert!(Cli::try_parse_from(["anyime-daemon"]).unwrap().command.is_none());
        assert!(matches!(
            Cli::try_parse_from(["anyime-daemon", "serve"]).unwrap().command,
            Some(Command::Serve)
        ));
        let lookup = Cli::try_parse_from([
            "anyime-daemon",
            "lookup",
            "/tmp/dicts",
            "nihao",
            "--traditional",
            "--limit",
            "10",
        ])
        .unwrap();
        assert!(matches!(
            lookup.command,
            Some(Command::Lookup {
                traditional: true,
                limit: 10,
                ..
            })
        ));
        assert!(matches!(
            Cli::try_parse_from(["anyime-daemon", "verify-lexicon", "/tmp/dicts"])
                .unwrap()
                .command,
            Some(Command::VerifyLexicon { .. })
        ));
        assert!(matches!(
            Cli::try_parse_from(["anyime-daemon", "verify-ltr", "/tmp/mdltr.bin"])
                .unwrap()
                .command,
            Some(Command::VerifyLtr { .. })
        ));
        assert!(matches!(
            Cli::try_parse_from(["anyime-daemon", "cloud-probe", "/tmp/reg.json", "nihao"])
                .unwrap()
                .command,
            Some(Command::CloudProbe { .. })
        ));
    }
}
