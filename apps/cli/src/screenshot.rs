use std::{
    io::Cursor,
    path::{Path, PathBuf},
};

use cap_recording::screenshot::{ScreenshotOptions, capture_screenshot_with_options};
use clap::Args;
use image::{DynamicImage, ImageFormat, ImageResult};
use serde::Serialize;

use crate::{OutputFormat, resolve_format, targets::CaptureTargetArgs, write_json};

#[derive(Args)]
pub struct Screenshot {
    #[command(flatten)]
    target: CaptureTargetArgs,
    #[arg(long, help = "Skip the desktop's screenshot automation rules")]
    no_automations: bool,
    /// Output image path (format inferred from extension, e.g. .png)
    #[arg(long)]
    path: PathBuf,
    /// Output format for the result (json emits {"path","width","height"})
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    format: OutputFormat,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ScreenshotResult {
    path: PathBuf,
    width: u32,
    height: u32,
}

impl Screenshot {
    pub async fn run(self, json: bool) -> Result<(), String> {
        let format = resolve_format(json, self.format);
        match self.run_inner(format).await {
            Ok(()) => Ok(()),
            Err(error) => {
                if format == OutputFormat::Json {
                    let _ = write_json(&serde_json::json!({ "error": error }));
                }
                Err(error)
            }
        }
    }

    async fn run_inner(self, format: OutputFormat) -> Result<(), String> {
        let target = self.target.resolve()?;
        let options = ScreenshotOptions {
            #[cfg(windows)]
            require_window_isolation: true,
        };
        let image = capture_screenshot_with_options(target.clone(), options)
            .await
            .map_err(|e| format!("Screenshot failed: {e:#}"))?;
        let (width, height) = (image.width(), image.height());
        save(&image, &self.path)
            .map_err(|e| format!("Failed to write screenshot to {}: {e}", self.path.display()))?;

        if !self.no_automations {
            crate::automation::run_screenshot(&self.path, &target).await;
        }

        match format {
            OutputFormat::Json => write_json(&ScreenshotResult {
                path: self.path,
                width,
                height,
            }),
            OutputFormat::Text => {
                println!("Screenshot saved: {}", self.path.display());
                Ok(())
            }
        }
    }
}

// Encoding first keeps an existing file when the format cannot be written.
fn save(image: &DynamicImage, path: &Path) -> ImageResult<()> {
    let mut encoded = Cursor::new(Vec::new());
    image.write_to(&mut encoded, ImageFormat::from_path(path)?)?;
    std::fs::write(path, encoded.into_inner())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_save_keeps_the_existing_file() {
        let directory = tempfile::tempdir().unwrap();
        let image = DynamicImage::new_rgba8(4, 3);
        for name in ["shot.dds", "shot.xyz"] {
            let path = directory.path().join(name);
            std::fs::write(&path, "previous contents").unwrap();
            assert!(save(&image, &path).is_err());
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                "previous contents",
                "{name}"
            );
        }
    }

    #[test]
    fn a_save_replaces_the_existing_file() {
        let directory = tempfile::tempdir().unwrap();
        let image = DynamicImage::new_rgba8(4, 3);
        for name in ["shot.png", "shot.jpg"] {
            let path = directory.path().join(name);
            std::fs::write(&path, vec![0; 4096]).unwrap();
            save(&image, &path).unwrap();
            let saved = image::open(&path).unwrap();
            assert_eq!((saved.width(), saved.height()), (4, 3), "{name}");
        }
    }
}
