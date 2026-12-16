use std::path::PathBuf;

use cap_recording::screenshot::{ScreenshotOptions, capture_screenshot_with_options};
use clap::Args;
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
        image
            .save(&self.path)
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
