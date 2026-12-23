//! Updates: asks GitHub for the newest release at launch, and on a click
//! swaps /Applications/Cutout.app for it and starts the new one.

use crate::{App, ACCENT};
use eframe::egui::{self, vec2, Color32, RichText};
use egui_phosphor::regular as ph;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

const API: &str = "https://api.github.com/repos/humboldt123/editor/releases/latest";

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// Nothing newer (or no answer).
    Current,
    Ready { version: String, url: String, sha256: String },
    Downloading,
    /// The new app is in place: restart into it.
    Installed(PathBuf),
    Failed(String),
}

#[derive(Clone)]
pub struct Updater(Arc<Mutex<State>>);

/// The .app this is running from (not for a bare `cargo run`).
fn bundle() -> Option<PathBuf> {
    let exe = std::fs::canonicalize(std::env::current_exe().ok()?).ok()?;
    exe.ancestors().find(|p| p.extension().is_some_and(|e| e == "app")).map(Path::to_path_buf)
}

fn newer(a: &str, than: &str) -> bool {
    let v = |s: &str| s.trim_start_matches('v').split('.').map(|x| x.parse::<u32>().unwrap_or(0)).collect::<Vec<_>>();
    v(a) > v(than)
}

fn parse(json: &[u8]) -> Option<State> {
    let v: serde_json::Value = serde_json::from_slice(json).ok()?;
    let version = v["tag_name"].as_str()?.trim_start_matches('v').to_string();
    let a = v["assets"].as_array()?.iter().find(|a| a["name"] == "Cutout.zip")?;
    let sha256 = a["digest"].as_str()?.strip_prefix("sha256:")?.to_string();
    Some(State::Ready { version, url: a["browser_download_url"].as_str()?.to_string(), sha256 })
}

impl Updater {
    pub fn check(ctx: egui::Context) -> Updater {
        let u = Updater(Arc::new(Mutex::new(State::Current)));
        if bundle().is_some() {
            let s = u.0.clone();
            // CUTOUT_RELEASE_API=file:///… stands in for GitHub, for testing
            let api = std::env::var("CUTOUT_RELEASE_API").unwrap_or_else(|_| API.into());
            std::thread::spawn(move || {
                let Ok(o) = Command::new("curl").args(["-fsSL", "--max-time", "15"]).arg(&api).output() else { return };
                if let Some(st @ State::Ready { .. }) = parse(&o.stdout) {
                    if matches!(&st, State::Ready { version, .. } if newer(version, env!("CARGO_PKG_VERSION"))) {
                        *s.lock().unwrap() = st;
                        ctx.request_repaint();
                    }
                }
            });
        }
        u
    }

    fn install(&self, ctx: egui::Context) {
        let State::Ready { url, sha256, .. } = self.0.lock().unwrap().clone() else { return };
        let Some(app) = bundle() else { return };
        *self.0.lock().unwrap() = State::Downloading;
        let s = self.0.clone();
        std::thread::spawn(move || {
            *s.lock().unwrap() = match fetch(&url, &sha256, &app) {
                Ok(()) => State::Installed(app),
                Err(e) => State::Failed(e),
            };
            ctx.request_repaint();
        });
    }
}

fn run(c: &mut Command) -> Result<String, String> {
    let o = c.output().map_err(|e| e.to_string())?;
    if o.status.success() { Ok(String::from_utf8_lossy(&o.stdout).to_string()) } else { Err(String::from_utf8_lossy(&o.stderr).trim().to_string()) }
}

fn fetch(url: &str, sha256: &str, app: &Path) -> Result<(), String> {
    // next to the app, so the swap is a rename
    let dir = app.with_extension(format!("update-{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| format!("can't write next to {}: {e}", app.display()))?;
    let r = (|| {
        let zip = dir.join("Cutout.zip");
        run(Command::new("curl").args(["-fsSL", "--max-time", "600", "-o"]).arg(&zip).arg(url))?;
        let sum = run(Command::new("shasum").args(["-a", "256"]).arg(&zip))?;
        if !sum.starts_with(sha256) {
            return Err("the download doesn't match its checksum".into());
        }
        run(Command::new("ditto").args(["-x", "-k"]).arg(&zip).arg(&dir))?;
        let new = dir.join("Cutout.app");
        run(Command::new("codesign").args(["--verify", "--strict"]).arg(&new))?;
        let old = dir.join("old.app");
        std::fs::rename(app, &old).map_err(|e| e.to_string())?;
        if let Err(e) = std::fs::rename(&new, app) {
            let _ = std::fs::rename(&old, app);
            return Err(e.to_string());
        }
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&dir);
    r
}

/// The update button (nothing when up to date).
pub fn button(app: &mut App, ui: &mut egui::Ui) {
    let st = app.updater.0.lock().unwrap().clone();
    let b = |ui: &mut egui::Ui, text: String| ui.add(egui::Button::new(RichText::new(text).size(12.0).color(Color32::WHITE)).fill(Color32::from_rgb(40, 100, 66)).min_size(vec2(0.0, 24.0)).corner_radius(4.0));
    match st {
        State::Current => {}
        State::Ready { version, .. } => {
            if b(ui, format!("{}  Update to {version}", ph::ARROW_CIRCLE_UP)).on_hover_text(format!("You have {}", env!("CARGO_PKG_VERSION"))).clicked() {
                app.updater.install(ui.ctx().clone());
            }
        }
        State::Downloading => {
            ui.label(RichText::new("Updating…").size(12.0).color(ACCENT));
        }
        State::Installed(path) => {
            if b(ui, format!("{}  Restart to finish", ph::ARROWS_CLOCKWISE)).on_hover_text("Saves first").clicked() {
                if app.dirty {
                    app.save();
                }
                if !app.dirty {
                    let _ = Command::new("sh").args(["-c", "sleep 1; open -n \"$0\""]).arg(&path).spawn();
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
        State::Failed(e) => {
            if b(ui, format!("{}  Update failed", ph::WARNING)).on_hover_text(e).clicked() {
                app.updater = Updater::check(ui.ctx().clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_a_release() {
        let j = br#"{"tag_name": "v0.10.1", "assets": [{"name": "Cutout.zip", "digest": "sha256:ab", "browser_download_url": "https://x/Cutout.zip"}]}"#;
        assert_eq!(parse(j), Some(State::Ready { version: "0.10.1".into(), url: "https://x/Cutout.zip".into(), sha256: "ab".into() }));
        assert_eq!(parse(br#"{"message": "Not Found"}"#), None);
        assert!(newer("0.10.1", "0.9.4") && !newer("v0.2.0", "0.2.0") && !newer("0.1.9", "0.2.0"));
    }
}
