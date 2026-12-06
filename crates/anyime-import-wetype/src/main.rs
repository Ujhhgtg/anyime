use std::{
    env,
    fs::{self, File, Permissions},
    io::{self, Read, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

use clap::Parser;
use zip::ZipArchive;

const ASSETS: [&str; 12] = [
    "bwcn.bin",
    "prism_v2.bin",
    "lmcn.bin",
    "stt.bin",
    "md.bin",
    "mdltr.bin",
    "hp_base.bin",
    "bccn.bin",
    "bwcnen.bin",
    "wkvc2e.bin",
    "ap.bin",
    "pcc.bin",
];

const APK_ASSET_PREFIX: &str = "assets/config/beta";

#[derive(Debug, Parser)]
#[command(
    name = "anyime-import-wetype",
    version,
    about = "Import WeType dictionaries and ranking models from an APK or extracted directory"
)]
struct Cli {
    /// Path to a WeType APK archive or an extracted assets/config/beta directory.
    source: PathBuf,
    /// Target directory for imported assets (defaults to $XDG_DATA_HOME/anyime/engines/wetype).
    #[arg(short, long)]
    output: Option<PathBuf>,
}

fn default_data_dir() -> io::Result<PathBuf> {
    let base = if let Some(dir) =
        env::var_os("XDG_DATA_HOME").filter(|path| Path::new(path).is_absolute())
    {
        PathBuf::from(dir)
    } else {
        let home = env::var_os("HOME")
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "HOME is unset"))?;
        PathBuf::from(home).join(".local/share")
    };
    Ok(base.join("anyime/engines/wetype"))
}

fn read_assets_from_dir(dir: &Path) -> io::Result<Vec<(&'static str, Vec<u8>)>> {
    let mut loaded = Vec::with_capacity(ASSETS.len());
    for asset in ASSETS {
        let path = dir.join(asset);
        let bytes = fs::read(&path).map_err(|error| {
            io::Error::new(error.kind(), format!("{}: {error}", path.display()))
        })?;
        if bytes.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{} is empty", path.display()),
            ));
        }
        loaded.push((asset, bytes));
    }
    Ok(loaded)
}

fn read_assets_from_apk(apk_path: &Path) -> io::Result<Vec<(&'static str, Vec<u8>)>> {
    let file = File::open(apk_path).map_err(|error| {
        io::Error::new(error.kind(), format!("{}: {error}", apk_path.display()))
    })?;
    let mut archive = ZipArchive::new(file).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{}: {error}", apk_path.display()),
        )
    })?;
    let mut loaded = Vec::with_capacity(ASSETS.len());
    for asset in ASSETS {
        let entry_name = format!("{APK_ASSET_PREFIX}/{asset}");
        let mut entry = archive.by_name(&entry_name).map_err(|error| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("{} ({entry_name}): {error}", apk_path.display()),
            )
        })?;
        let mut bytes = Vec::with_capacity(usize::try_from(entry.size()).unwrap_or(0));
        entry.read_to_end(&mut bytes)?;
        if bytes.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{} ({entry_name}) is empty", apk_path.display()),
            ));
        }
        loaded.push((asset, bytes));
    }
    Ok(loaded)
}

fn write_asset(target_dir: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let final_path = target_dir.join(name);
    let tmp_path = target_dir.join(format!(".{name}.tmp.{}", std::process::id()));
    let write_result = (|| {
        let mut file = File::create(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::set_permissions(&tmp_path, Permissions::from_mode(0o644))?;
        fs::rename(&tmp_path, &final_path)
    })();
    if write_result.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_result
}

fn import(source: &Path, output_dir: &Path) -> io::Result<()> {
    let assets = if source.is_dir() {
        read_assets_from_dir(source)?
    } else {
        read_assets_from_apk(source)?
    };
    fs::create_dir_all(output_dir)?;
    for (name, bytes) in assets {
        write_asset(output_dir, name, &bytes)?;
    }
    Ok(())
}

fn main() -> io::Result<()> {
    let cli = Cli::parse();
    let output_dir = match cli.output {
        Some(path) => path,
        None => default_data_dir()?,
    };
    import(&cli.source, &output_dir)?;
    println!("{}", output_dir.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use zip::write::SimpleFileOptions;

    #[test]
    fn cli_parses_source_and_optional_output() {
        let parsed = Cli::try_parse_from(["anyime-import-wetype", "/tmp/wetype.apk"]).unwrap();
        assert_eq!(parsed.source, PathBuf::from("/tmp/wetype.apk"));
        assert!(parsed.output.is_none());

        let with_out = Cli::try_parse_from([
            "anyime-import-wetype",
            "/tmp/beta",
            "--output",
            "/tmp/out",
        ])
        .unwrap();
        assert_eq!(with_out.source, PathBuf::from("/tmp/beta"));
        assert_eq!(with_out.output, Some(PathBuf::from("/tmp/out")));
    }

    #[test]
    fn imports_from_directory_and_apk_zip() {
        let base = env::temp_dir().join(format!("anyime-import-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let src_dir = base.join("src");
        let dst_dir = base.join("dst_dir");
        let dst_apk = base.join("dst_apk");
        let apk_path = base.join("test.apk");
        fs::create_dir_all(&src_dir).unwrap();

        for asset in ASSETS {
            fs::write(src_dir.join(asset), format!("data:{asset}")).unwrap();
        }
        import(&src_dir, &dst_dir).unwrap();
        for asset in ASSETS {
            assert_eq!(
                fs::read_to_string(dst_dir.join(asset)).unwrap(),
                format!("data:{asset}")
            );
        }

        let file = File::create(&apk_path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        for asset in ASSETS {
            writer
                .start_file(
                    format!("{APK_ASSET_PREFIX}/{asset}"),
                    SimpleFileOptions::default(),
                )
                .unwrap();
            writer
                .write_all(format!("apk:{asset}").as_bytes())
                .unwrap();
        }
        writer.finish().unwrap();

        import(&apk_path, &dst_apk).unwrap();
        for asset in ASSETS {
            assert_eq!(
                fs::read_to_string(dst_apk.join(asset)).unwrap(),
                format!("apk:{asset}")
            );
        }

        let _ = fs::remove_dir_all(&base);
    }
}
