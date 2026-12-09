use std::{
    env, fs,
    io::{BufWriter, Write},
    path::PathBuf,
};

use anyhow::{Context, Result};

use crate::state::Preferences;

fn path() -> Result<PathBuf> {
    Ok(
        PathBuf::from(env::var_os("APPDATA").context("APPDATA is unavailable")?)
            .join("WindowFilter")
            .join("settings.json"),
    )
}

pub fn load() -> Result<Preferences> {
    match fs::read(path()?) {
        Ok(bytes) => serde_json::from_slice(&bytes).context("Reading settings.json"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Preferences::default()),
        Err(error) => Err(error).context("Opening settings.json"),
    }
}

pub fn save(prefs: &Preferences) -> Result<()> {
    let path = path()?;
    fs::create_dir_all(path.parent().context("Settings directory missing")?)?;
    // Give each running process its own temporary file before replacing the settings.
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    let result = (|| {
        let mut writer = BufWriter::new(fs::File::create(&temporary)?);
        serde_json::to_writer_pretty(&mut writer, prefs)?;
        writer.flush()?;
        writer.get_ref().sync_all()?;
        drop(writer);
        fs::rename(&temporary, &path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        filters::builtins,
        state::{Area, Backend},
    };

    #[test]
    fn settings_and_presets_round_trip() {
        let mut prefs = Preferences {
            custom_presets: builtins(),
            ..Preferences::default()
        };
        prefs.params = prefs.custom_presets[9].params;
        prefs.settings.backend = Backend::WindowCapture;
        prefs.settings.area = Area::ClientArea;
        prefs.settings.crop.left = 123;
        prefs.settings.pin = true;
        prefs.settings.exclude = true;
        prefs.preset_index = 9;
        let encoded = serde_json::to_vec(&prefs).unwrap();
        let decoded: Preferences = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(prefs, decoded);
    }
}
