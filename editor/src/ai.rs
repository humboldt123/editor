//! Claude buddy panel: a chat on the right that runs the local Claude Code CLI
//! headless (`claude -p … --output-format stream-json`) in the repo root, so it
//! edits the scene JSON in place and the editor's file watcher picks it up.
//!
//! One child process per message. The conversation carries over with
//! `--resume <session_id>`; the id is kept per scene in
//! `renders/autosave/<scene-stem>.claude-session`.

use crate::timeline::{T_DEFAULT, T_SUBDUED};
use crate::ACCENT;
use eframe::egui::{self, vec2, Color32, RichText, Stroke};
use egui_phosphor::regular as ph;
use serde_json::Value;
use std::collections::HashSet;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::time::Instant;

const PANEL_FILL: Color32 = Color32::from_rgb(20, 24, 25);
const BUBBLE: Color32 = Color32::from_rgb(34, 39, 42);
const USER_BUBBLE: Color32 = Color32::from_rgb(70, 48, 30);
const ERR: Color32 = Color32::from_rgb(232, 96, 86);
const EDGE: Color32 = Color32::from_rgb(38, 43, 46);

const ALLOWED_TOOLS: &str = "Read Edit Write Glob Grep Bash(python3:*) Bash(ffmpeg:*) Bash(ffprobe:*) Bash(ls:*) Bash(curl:*) Bash(cutout:*)";

const SUGGESTIONS: [&str; 4] = ["Make it bob gently", "Add a caption card above this", "Tighten the timing to the words", "Generate a background with fal"];

const GUIDE: &str = concat!("\
You are the assistant inside the cutout editor, a native editor for paper-cutout reel scenes. \
The user is looking at the scene in the editor right now; every message ends with an <editor-context> block \
(scene path relative to the repo root, playhead time, canvas size/fps, the selected layer's id and JSON, selected keyframes). \
\"this\"/\"it\" means the selected layer unless the user says otherwise.

How to work:
- Edit the scene JSON at the given path in place. The editor reloads it from disk as soon as you save. \
Keep it valid JSON with 2-space indent, and leave other layers and fields untouched unless asked.
- The format is defined by the editor's source: ", env!("CARGO_MANIFEST_DIR"), "/../core/src/scene.rs and ", env!("CARGO_MANIFEST_DIR"), "/../core/src/anim.rs (read them once if you need to). \
Layers have type image/text/solid/shape/baked/comp/group/adjustment/shader (comp: another scene file as a layer). \
Tracks are a constant, a list of {\"t\",\"v\",\"ease\"} keyframes, or an expression string; \
eases are linear/hold/in/out/inout/smooth/back/elastic/bounce/in_cubic/out_cubic/in_expo/out_expo, {\"back\":c}, {\"steps\":n} or {\"bezier\":[x1,y1,x2,y2]}. Rotation is clockwise degrees. \
`track` is the timeline row (higher draws on top), `group` is a folder name. Layers can also have sticker/shadow/wobble/shake.
- Expressions (core/src/expr.rs): \"sin(t*3)*4\", \"[540 + 200*t, 960 - 0.5*980*t^2]\", {\"keys\": [...], \"expr\": \"value + wiggle(3, 8)\"}; \
variables t, lt, dur, fps, frame, value, copy/i/n/u, p.<key>; functions include clamp lerp prog noise rand wiggle ease_out back bounce. \
Text placeholders: \"{floor(lerp(0,100,ease_out(lt/2))):03}%\", \"{x:.1}\".
- Layer power tools (README sections Effects, masks and expressions; Making components): `effects` stacks (blur, radial_blur, chromatic, \
gradient_map, bloom, dither, vignette, color_key, glitch, expr, shader... registry in core/src/fx.rs EFFECTS), scene `post` effects, \
`mask`, `matte`, `repeat`, `parent`, `follow` (move along a path), group layers (`unit`), adjustment layers, shape `dash`/`ops`, \
procedural fills (noise/checker/stripes), flipbooks (`frames`, `sheet`, `frame`) and `tile` on images, text `stroke` and `reveal_mode: pop`. \
Prefer these to new image assets.
- Shaders: a `shader` layer or effect with WGSL `fn shade(uv: vec2<f32>, px: vec2<f32>) -> vec4<f32>` (straight RGBA); \
`u.time`, `u.lt`, `u.resolution`, `param(i)`, `u.colors[i]`, `input(uv)` for effects, `hash`, `noise`.
- Components: reusable pieces are scenes with `params` ([{key,label,type: number|text|color|image|choice|bool,default}]) read as p.key, \
\"{{p.key}}\" in strings or \"p.color\"; a comp layer sets `params` (constants, keys or expressions). New components go in the project's \
scripts/cutout/components/ folder (`cutout new component <name>` scaffolds one).
- Look at motion with `cutout preview <scene-or-component> [--params k=v] --frames 8 -o /tmp/sheet.png` (a labeled contact sheet) \
or `cutout still <scene> <t> /tmp/x.png`, and read the image.
- After editing, run `cutout check <scene>` and fix whatever it reports.
- Follow the repo's CLAUDE.md / AGENTS.md rules: curly quotes in text, keep text out of the bottom 20% and the right-side icon rail, no static text PNGs. \
The reel-cutout-scenes skill may be available for style guidance.
- New image assets go under assets/sources/<slug>/. For generated images use the fal MCP tools if you have them, \
otherwise the fal HTTP API via curl with $FAL_KEY; if neither is available, say so plainly instead of faking an asset.
- Reply briefly (2-4 sentences): what you changed, and anything the user should check.");

/// What the editor knows right now; passed to `ui` and `send` every call.
pub struct AiContext {
    pub root: PathBuf,
    pub scene_path: Option<PathBuf>,
    pub t: f32,
    pub selected: Option<(String, String)>,
    pub selected_keys: Vec<String>,
    pub canvas: (u32, u32),
    pub fps: f32,
}

#[derive(Debug, Clone, PartialEq)]
enum Item {
    User(String),
    Text(String),
    Tool { icon: &'static str, label: String },
    ToolErr(String),
    Error(String),
    Note(String),
    Done(String),
}

/// The transcript plus the stream-json parser state. Kept apart from the
/// process plumbing so it can be unit-tested with canned lines.
#[derive(Default)]
struct Transcript {
    items: Vec<Item>,
    root: String,
    /// Index of the Text item currently receiving deltas.
    cur_text: Option<usize>,
    cur_msg: Option<String>,
    /// Message ids whose text already arrived as deltas (skip it in the full `assistant` event).
    streamed: HashSet<String>,
    any_delta: bool,
    tools_seen: HashSet<String>,
    session: Option<String>,
    got_result: bool,
    turn_text: bool,
}

impl Transcript {
    fn begin_turn(&mut self, root: &Path) {
        self.root = root.to_string_lossy().trim_end_matches('/').to_string();
        self.cur_text = None;
        self.cur_msg = None;
        self.streamed.clear();
        self.any_delta = false;
        self.got_result = false;
        self.turn_text = false;
    }

    fn rel(&self, p: &str) -> String {
        if !self.root.is_empty() {
            if let Some(r) = p.strip_prefix(&self.root) {
                return r.trim_start_matches('/').to_string();
            }
        }
        p.to_string()
    }

    fn push(&mut self, it: Item) {
        self.cur_text = None;
        self.items.push(it);
    }

    fn append_text(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        self.turn_text = true;
        match self.cur_text {
            Some(i) if i == self.items.len() - 1 => {
                if let Item::Text(t) = &mut self.items[i] {
                    t.push_str(s);
                }
            }
            _ => {
                self.items.push(Item::Text(s.to_string()));
                self.cur_text = Some(self.items.len() - 1);
            }
        }
    }

    /// Feed one stdout line. Returns true if it changed anything visible.
    fn handle_line(&mut self, line: &str) -> bool {
        let line = line.trim();
        if line.is_empty() {
            return false;
        }
        let v: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            // not JSON: the CLI sometimes prints plain warnings; show them quietly
            Err(_) => {
                self.push(Item::Note(line.chars().take(300).collect()));
                return true;
            }
        };
        if let Some(id) = v.get("session_id").and_then(Value::as_str) {
            if !id.is_empty() {
                self.session = Some(id.to_string());
            }
        }
        // subagent traffic (Task tool) is noise here
        if v.get("parent_tool_use_id").is_some_and(|p| !p.is_null()) {
            return false;
        }
        match v.get("type").and_then(Value::as_str).unwrap_or("") {
            "stream_event" => self.stream_event(v.get("event").unwrap_or(&Value::Null)),
            "assistant" => self.assistant(v.get("message").unwrap_or(&Value::Null)),
            "user" => self.user(v.get("message").unwrap_or(&Value::Null)),
            "result" => {
                self.result(&v);
                true
            }
            _ => false,
        }
    }

    fn stream_event(&mut self, e: &Value) -> bool {
        match e.get("type").and_then(Value::as_str).unwrap_or("") {
            "message_start" => {
                self.cur_msg = e.pointer("/message/id").and_then(Value::as_str).map(str::to_string);
                self.cur_text = None;
                false
            }
            "content_block_start" | "content_block_stop" | "message_stop" => {
                self.cur_text = None;
                false
            }
            "content_block_delta" => {
                let d = e.get("delta").unwrap_or(&Value::Null);
                if d.get("type").and_then(Value::as_str) != Some("text_delta") {
                    return false;
                }
                let Some(s) = d.get("text").and_then(Value::as_str) else { return false };
                self.any_delta = true;
                if let Some(m) = &self.cur_msg {
                    self.streamed.insert(m.clone());
                }
                self.append_text(s);
                true
            }
            _ => false,
        }
    }

    fn assistant(&mut self, m: &Value) -> bool {
        let id = m.get("id").and_then(Value::as_str);
        let text_streamed = match id {
            Some(id) => self.streamed.contains(id),
            None => self.any_delta,
        };
        let mut changed = false;
        for b in m.get("content").and_then(Value::as_array).into_iter().flatten() {
            match b.get("type").and_then(Value::as_str).unwrap_or("") {
                "text" if !text_streamed => {
                    let s = b.get("text").and_then(Value::as_str).unwrap_or("").trim();
                    if s.is_empty() || matches!(self.items.last(), Some(Item::Text(t)) if t.trim() == s) {
                        continue;
                    }
                    self.push(Item::Text(s.to_string()));
                    self.turn_text = true;
                    changed = true;
                }
                "tool_use" => {
                    let tid = b.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                    if !tid.is_empty() && !self.tools_seen.insert(tid) {
                        continue;
                    }
                    let name = b.get("name").and_then(Value::as_str).unwrap_or("tool");
                    let (icon, label) = self.tool_label(name, b.get("input").unwrap_or(&Value::Null));
                    self.push(Item::Tool { icon, label });
                    changed = true;
                }
                _ => {}
            }
        }
        changed
    }

    fn user(&mut self, m: &Value) -> bool {
        let mut changed = false;
        for b in m.get("content").and_then(Value::as_array).into_iter().flatten() {
            if b.get("type").and_then(Value::as_str) != Some("tool_result") || b.get("is_error").and_then(Value::as_bool) != Some(true) {
                continue;
            }
            let txt = match b.get("content") {
                Some(Value::String(s)) => s.clone(),
                Some(Value::Array(a)) => a.iter().filter_map(|x| x.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join(" "),
                _ => String::new(),
            };
            let one = txt.split_whitespace().collect::<Vec<_>>().join(" ");
            self.push(Item::ToolErr(clip(&one, 160)));
            changed = true;
        }
        if changed {
            self.cur_text = None;
        }
        changed
    }

    fn result(&mut self, v: &Value) {
        self.got_result = true;
        let is_error = v.get("is_error").and_then(Value::as_bool).unwrap_or(false)
            || v.get("subtype").and_then(Value::as_str).is_some_and(|s| s.starts_with("error"));
        let res = v.get("result").and_then(Value::as_str).unwrap_or("").trim().to_string();
        if is_error {
            let msg = if res.is_empty() { v.get("subtype").and_then(Value::as_str).unwrap_or("error").to_string() } else { res };
            self.push(Item::Error(msg));
        } else if !self.turn_text && !res.is_empty() {
            self.push(Item::Text(res));
        }
        let mut meta = Vec::new();
        if let Some(ms) = v.get("duration_ms").and_then(Value::as_f64) {
            meta.push(format!("{:.1}s", ms / 1000.0));
        }
        if let Some(c) = v.get("total_cost_usd").and_then(Value::as_f64) {
            meta.push(format!("${c:.3}"));
        }
        if let Some(n) = v.get("num_turns").and_then(Value::as_u64) {
            meta.push(format!("{n} turn{}", if n == 1 { "" } else { "s" }));
        }
        if !meta.is_empty() {
            self.push(Item::Done(meta.join(" · ")));
        }
    }

    fn tool_label(&self, name: &str, input: &Value) -> (&'static str, String) {
        let s = |k: &str| input.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        match name {
            "Edit" | "MultiEdit" => (ph::PENCIL_SIMPLE, format!("Edit {}", self.rel(&s("file_path")))),
            "Write" => (ph::FILE_PLUS, format!("Write {}", self.rel(&s("file_path")))),
            "Read" => (ph::FILE_TEXT, format!("Read {}", self.rel(&s("file_path")))),
            "Glob" => (ph::MAGNIFYING_GLASS, format!("Glob {}", s("pattern"))),
            "Grep" => (ph::MAGNIFYING_GLASS, format!("Grep {}", s("pattern"))),
            "Bash" => {
                let cmd = s("command");
                let first = cmd.lines().next().unwrap_or("").replace(&format!("{}/", self.root), "");
                (ph::TERMINAL_WINDOW, format!("Bash {}", clip(&first, 90)))
            }
            n if n.starts_with("mcp__") => {
                let short = n.rsplit("__").next().unwrap_or(n);
                (ph::LIGHTNING, format!("{short} (MCP)"))
            }
            n => (ph::WRENCH, n.to_string()),
        }
    }
}

fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n).collect::<String>())
    }
}

enum Ev {
    Out(String),
    Err(String),
    Eof,
}

struct Run {
    child: Child,
    rx: Receiver<Ev>,
    eof: bool,
    stderr: String,
    started: Instant,
    /// Where to persist the session id this run reports.
    save_to: Option<PathBuf>,
    resumed: bool,
}

pub struct Ai {
    tr: Transcript,
    input: String,
    run: Option<Run>,
    /// Scene the current session/transcript belongs to.
    scene_key: Option<PathBuf>,
    ctx: Option<egui::Context>,
    focus_input: bool,
}

fn session_file(root: &Path, scene: &Path) -> Option<PathBuf> {
    let stem = scene.file_stem()?.to_string_lossy().to_string();
    Some(root.join("renders/autosave").join(format!("{stem}.claude-session")))
}

impl Default for Ai {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Ai {
    fn drop(&mut self) {
        if let Some(r) = &mut self.run {
            let _ = r.child.kill();
        }
    }
}

impl Ai {
    pub fn new() -> Ai {
        Ai { tr: Transcript::default(), input: String::new(), run: None, scene_key: None, ctx: None, focus_input: false }
    }

    pub fn busy(&self) -> bool {
        self.run.is_some()
    }

    /// Switch session/transcript when the editor opens a different scene.
    fn sync_scene(&mut self, cx: &AiContext) {
        if self.scene_key == cx.scene_path || self.busy() {
            return;
        }
        self.scene_key = cx.scene_path.clone();
        self.tr = Transcript::default();
        let saved = cx
            .scene_path
            .as_deref()
            .and_then(|s| session_file(&cx.root, s))
            .and_then(|f| std::fs::read_to_string(f).ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        if saved.is_some() {
            self.tr.items.push(Item::Note("Continuing the earlier chat for this scene (Claude still has its context).".into()));
        }
        self.tr.session = saved;
    }

    fn new_chat(&mut self, cx: &AiContext) {
        self.stop();
        if let Some(f) = cx.scene_path.as_deref().and_then(|s| session_file(&cx.root, s)) {
            let _ = std::fs::remove_file(f);
        }
        self.tr = Transcript::default();
        self.scene_key = cx.scene_path.clone();
    }

    fn stop(&mut self) {
        if let Some(mut r) = self.run.take() {
            let _ = r.child.kill();
            let _ = r.child.wait();
            self.tr.push(Item::Error("Stopped.".into()));
            self.persist(r.save_to.as_deref());
        }
    }

    fn persist(&self, to: Option<&Path>) {
        let (Some(f), Some(id)) = (to, self.tr.session.as_deref()) else { return };
        if std::fs::read_to_string(f).is_ok_and(|s| s.trim() == id) {
            return;
        }
        if let Some(dir) = f.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(f, id);
    }

    fn build_prompt(msg: &str, cx: &AiContext) -> String {
        let mut p = msg.trim().to_string();
        // a leading '-' would be parsed as a CLI flag
        if p.starts_with('-') {
            p.insert(0, ' ');
        }
        p.push_str("\n\n<editor-context>\n");
        match &cx.scene_path {
            Some(s) => {
                let rel = s.strip_prefix(&cx.root).unwrap_or(s);
                p.push_str(&format!("scene: {}\n", rel.display()));
            }
            None => p.push_str("scene: (unsaved, no file)\n"),
        }
        p.push_str(&format!("playhead: {:.2}s · canvas {}x{} @ {}fps\n", cx.t, cx.canvas.0, cx.canvas.1, cx.fps));
        match &cx.selected {
            Some((id, json)) => {
                let json = if json.len() > 6000 {
                    let mut cut = 6000;
                    while !json.is_char_boundary(cut) {
                        cut -= 1;
                    }
                    format!("{}\n… (truncated; read the scene file for the rest)", &json[..cut])
                } else {
                    json.clone()
                };
                p.push_str(&format!("selected layer: {id}\n```json\n{json}\n```\n"));
            }
            None => p.push_str("selected layer: none\n"),
        }
        if !cx.selected_keys.is_empty() {
            p.push_str(&format!("selected keys: {}\n", cx.selected_keys.join("; ")));
        }
        p.push_str("</editor-context>");
        p
    }

    pub fn send(&mut self, msg: String, cx: &AiContext) {
        if self.busy() || msg.trim().is_empty() {
            return;
        }
        self.sync_scene(cx);
        self.tr.push(Item::User(msg.trim().to_string()));
        self.tr.begin_turn(&cx.root);
        let prompt = Self::build_prompt(&msg, cx);

        let bin = ["/opt/homebrew/bin/claude", "/usr/local/bin/claude"].into_iter().find(|p| Path::new(p).exists()).unwrap_or("claude");
        let mut cmd = Command::new(bin);
        cmd.arg("-p")
            .arg(&prompt)
            .args(["--output-format", "stream-json", "--verbose", "--include-partial-messages"])
            .args(["--permission-mode", "acceptEdits"])
            .args(["--append-system-prompt", GUIDE]);
        let resumed = self.tr.session.is_some();
        if let Some(id) = &self.tr.session {
            cmd.args(["--resume", id]);
        }
        // variadic flag last so it can't swallow anything after it
        cmd.args(["--allowedTools", ALLOWED_TOOLS]);
        cmd.current_dir(&cx.root).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        // the CLI refuses to start "inside another Claude Code session" if these leak in
        for (k, _) in std::env::vars_os() {
            if k.to_string_lossy().starts_with("CLAUDE") {
                cmd.env_remove(&k);
            }
        }
        // apps started from Finder get a bare PATH; claude needs node, and its tools need ffmpeg/python3
        let path = std::env::var("PATH").unwrap_or_default();
        let mut parts: Vec<&str> = path.split(':').filter(|s| !s.is_empty()).collect();
        for extra in ["/usr/local/bin", "/opt/homebrew/bin"] {
            if !parts.contains(&extra) {
                parts.insert(0, extra);
            }
        }
        cmd.env("PATH", parts.join(":"));

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                self.tr.push(Item::Error(format!("Couldn't start claude ({bin}): {e}")));
                return;
            }
        };
        let (tx, rx) = channel();
        if let Some(out) = child.stdout.take() {
            let tx = tx.clone();
            let ctx = self.ctx.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(out).lines() {
                    let Ok(line) = line else { break };
                    if tx.send(Ev::Out(line)).is_err() {
                        return;
                    }
                    if let Some(c) = &ctx {
                        c.request_repaint();
                    }
                }
                let _ = tx.send(Ev::Eof);
                if let Some(c) = &ctx {
                    c.request_repaint();
                }
            });
        }
        if let Some(err) = child.stderr.take() {
            let ctx = self.ctx.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(err).lines() {
                    let Ok(line) = line else { break };
                    if tx.send(Ev::Err(line)).is_err() {
                        return;
                    }
                    if let Some(c) = &ctx {
                        c.request_repaint();
                    }
                }
            });
        }
        let save_to = cx.scene_path.as_deref().and_then(|s| session_file(&cx.root, s));
        self.run = Some(Run { child, rx, eof: false, stderr: String::new(), started: Instant::now(), save_to, resumed });
    }

    pub fn poll(&mut self) -> bool {
        let Some(r) = &mut self.run else { return false };
        let mut changed = false;
        loop {
            match r.rx.try_recv() {
                Ok(Ev::Out(l)) => changed |= self.tr.handle_line(&l),
                Ok(Ev::Err(l)) => {
                    r.stderr.push_str(&l);
                    r.stderr.push('\n');
                }
                Ok(Ev::Eof) => r.eof = true,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    r.eof = true;
                    break;
                }
            }
        }
        let save_to = r.save_to.clone();
        let exited = match r.child.try_wait() {
            Ok(Some(st)) => Some(st.success()),
            Ok(None) => None,
            Err(_) => Some(false),
        };
        if let Some(ok) = exited {
            if r.eof || self.tr.got_result {
                let r = self.run.take().unwrap();
                if !self.tr.got_result || !ok {
                    let err = r.stderr.trim();
                    if r.resumed && err.contains("No conversation found") {
                        self.tr.session = None;
                        if let Some(f) = &save_to {
                            let _ = std::fs::remove_file(f);
                        }
                        self.tr.push(Item::Error("The saved chat session is gone; starting fresh next message.".into()));
                    } else if !self.tr.got_result {
                        let tail: String = err.chars().rev().take(600).collect::<Vec<_>>().into_iter().rev().collect();
                        let msg = if tail.is_empty() { "claude exited without a reply.".to_string() } else { tail };
                        self.tr.push(Item::Error(msg));
                    }
                }
                changed = true;
            }
        }
        self.persist(save_to.as_deref());
        changed
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, cx: &AiContext) -> Option<String> {
        if self.ctx.is_none() {
            self.ctx = Some(ui.ctx().clone());
        }
        self.sync_scene(cx);
        if self.busy() {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
        }
        ui.painter().rect_filled(ui.max_rect(), 0.0, PANEL_FILL);
        let mut out = None;

        egui::TopBottomPanel::top("ai_head").frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(2, 6))).show_separator_line(false).show_inside(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(ph::SPARKLE).size(16.0).color(ACCENT));
                ui.label(RichText::new("Claude").size(13.0).strong().color(T_DEFAULT));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let b = egui::Button::new(RichText::new(ph::NOTE_PENCIL).size(15.0)).min_size(vec2(26.0, 24.0));
                    if ui.add(b).on_hover_text("New chat (forgets this scene's conversation)").clicked() {
                        self.new_chat(cx);
                    }
                    let what = match (&cx.selected, &cx.scene_path) {
                        (Some((id, _)), _) => id.clone(),
                        (None, Some(p)) => p.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_else(|| "scene".into()),
                        (None, None) => "scene".into(),
                    };
                    egui::Frame::new().fill(BUBBLE).corner_radius(8.0).inner_margin(egui::Margin::symmetric(7, 2)).show(ui, |ui| {
                        ui.set_max_width((ui.available_width() - 4.0).max(40.0));
                        ui.add(egui::Label::new(RichText::new(format!("{} {what}", ph::CROSSHAIR)).size(11.0).color(T_SUBDUED)).truncate())
                            .on_hover_text("Context Claude gets with your message: this layer's JSON, the playhead and selected keys");
                    });
                });
            });
        });

        egui::TopBottomPanel::bottom("ai_compose")
            .frame(egui::Frame::new().inner_margin(egui::Margin { left: 0, right: 0, top: 6, bottom: 8 }))
            .show_separator_line(false)
            .show_inside(ui, |ui| {
                if cx.scene_path.is_none() {
                    ui.label(RichText::new(format!("{} Save the scene to a file first; Claude edits it on disk.", ph::WARNING)).size(11.0).color(T_SUBDUED));
                }
                let id = egui::Id::new("ai_input");
                let focused = ui.memory(|m| m.has_focus(id));
                let mut submit = false;
                if focused && !self.busy() {
                    submit = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
                }
                egui::Frame::new().fill(BUBBLE).corner_radius(8.0).stroke(Stroke::new(1.0f32, if focused { ACCENT.gamma_multiply(0.6) } else { EDGE })).inner_margin(egui::Margin::same(6)).show(ui, |ui| {
                    let te = egui::TextEdit::multiline(&mut self.input)
                        .id(id)
                        .frame(false)
                        .desired_rows(3)
                        .desired_width(f32::INFINITY)
                        .font(egui::FontId::proportional(12.5))
                        .hint_text("Ask Claude to change the scene…  (Shift+Enter for a new line)");
                    let r = ui.add(te);
                    if self.focus_input {
                        r.request_focus();
                        self.focus_input = false;
                    }
                    ui.horizontal(|ui| {
                        if let Some(run) = &self.run {
                            ui.add(egui::Spinner::new().size(12.0).color(T_SUBDUED));
                            ui.label(RichText::new(format!("working… {:.0}s", run.started.elapsed().as_secs_f32())).size(11.0).color(T_SUBDUED));
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if self.busy() {
                                let b = egui::Button::new(RichText::new(format!("{} Stop", ph::STOP)).size(12.0).color(T_DEFAULT)).corner_radius(6.0).min_size(vec2(64.0, 24.0));
                                if ui.add(b).on_hover_text("Kill the Claude process").clicked() {
                                    self.stop();
                                }
                            } else {
                                let can = cx.scene_path.is_some() && !self.input.trim().is_empty();
                                let b = egui::Button::new(RichText::new(format!("{} Send", ph::PAPER_PLANE_RIGHT)).size(12.0).color(Color32::from_rgb(20, 16, 12)).strong())
                                    .fill(ACCENT)
                                    .corner_radius(6.0)
                                    .min_size(vec2(64.0, 24.0));
                                if ui.add_enabled(can, b).on_hover_text("Send (Enter)").clicked() {
                                    submit = true;
                                }
                            }
                        });
                    });
                });
                if submit && !self.busy() && cx.scene_path.is_some() && !self.input.trim().is_empty() {
                    out = Some(std::mem::take(&mut self.input).trim().to_string());
                    self.focus_input = true;
                }
            });

        egui::CentralPanel::default().frame(egui::Frame::new()).show_inside(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                if self.tr.items.is_empty() {
                    self.empty_state(ui);
                }
                let w = ui.available_width();
                for it in &self.tr.items {
                    item_ui(ui, it, w);
                }
                ui.add_space(4.0);
            });
        });
        out
    }

    fn empty_state(&mut self, ui: &mut egui::Ui) {
        ui.add_space(18.0);
        ui.vertical_centered(|ui| {
            ui.label(RichText::new(ph::SPARKLE).size(28.0).color(ACCENT.gamma_multiply(0.7)));
            ui.label(RichText::new("Select a layer and tell Claude what to change.").size(12.0).color(T_SUBDUED));
        });
        ui.add_space(10.0);
        for s in SUGGESTIONS {
            let b = egui::Button::new(RichText::new(s).size(12.0).color(T_DEFAULT)).fill(BUBBLE).corner_radius(8.0).stroke(Stroke::new(1.0f32, EDGE)).min_size(vec2(0.0, 24.0));
            if ui.add(b).clicked() {
                self.input = s.to_string();
                self.focus_input = true;
            }
        }
    }
}

fn item_ui(ui: &mut egui::Ui, it: &Item, w: f32) {
    let bubble = |fill: Color32| egui::Frame::new().fill(fill).corner_radius(8.0).inner_margin(egui::Margin::symmetric(9, 6));
    match it {
        Item::User(s) => {
            ui.with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
                bubble(USER_BUBBLE).show(ui, |ui| {
                    ui.set_max_width(w * 0.82);
                    ui.add(egui::Label::new(RichText::new(s).size(12.5).color(Color32::from_rgb(240, 226, 210))).wrap());
                });
            });
        }
        Item::Text(s) => {
            bubble(BUBBLE).show(ui, |ui| {
                ui.set_max_width(w * 0.92);
                ui.add(egui::Label::new(RichText::new(s.trim()).size(12.5).color(T_DEFAULT)).wrap());
            });
        }
        Item::Tool { icon, label } => {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                ui.add_space(4.0);
                ui.label(RichText::new(*icon).size(12.0).color(T_SUBDUED));
                ui.add(egui::Label::new(RichText::new(label).monospace().size(10.5).color(T_SUBDUED)).truncate()).on_hover_text(label);
            });
        }
        Item::ToolErr(s) => {
            ui.horizontal(|ui| {
                ui.add_space(4.0);
                ui.label(RichText::new(ph::WARNING).size(12.0).color(ERR.gamma_multiply(0.8)));
                ui.add(egui::Label::new(RichText::new(s).size(10.5).color(ERR.gamma_multiply(0.8))).truncate()).on_hover_text(s);
            });
        }
        Item::Error(s) => {
            bubble(Color32::from_rgb(52, 28, 28)).show(ui, |ui| {
                ui.set_max_width(w * 0.92);
                ui.add(egui::Label::new(RichText::new(format!("{} {s}", ph::WARNING_CIRCLE)).size(12.0).color(ERR)).wrap());
            });
        }
        Item::Note(s) => {
            ui.add(egui::Label::new(RichText::new(s).size(11.0).italics().color(T_SUBDUED)).wrap());
        }
        Item::Done(s) => {
            ui.horizontal(|ui| {
                ui.add_space(4.0);
                ui.label(RichText::new(format!("{} {s}", ph::CHECK)).size(10.5).color(T_SUBDUED));
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(lines: &[&str]) -> Transcript {
        let mut t = Transcript::default();
        t.begin_turn(Path::new("/repo"));
        for l in lines {
            t.handle_line(l);
        }
        t
    }

    #[test]
    fn streamed_text_not_duplicated_and_tools_shown() {
        let t = feed(&[
            r#"{"type":"system","subtype":"init","session_id":"abc-123","tools":[]}"#,
            r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"msg_1"}},"session_id":"abc-123","parent_tool_use_id":null}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}},"parent_tool_use_id":null}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Making the owl "}},"parent_tool_use_id":null}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"bob."}},"parent_tool_use_id":null}"#,
            r#"{"type":"assistant","message":{"id":"msg_1","content":[{"type":"text","text":"Making the owl bob."}]},"parent_tool_use_id":null,"session_id":"abc-123"}"#,
            r#"{"type":"assistant","message":{"id":"msg_1","content":[{"type":"tool_use","id":"tu_1","name":"Edit","input":{"file_path":"/repo/scenes/owl.json","old_string":"a","new_string":"b"}}]},"parent_tool_use_id":null}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"tu_1","is_error":true,"content":"String not found in file"}]},"parent_tool_use_id":null}"#,
            r#"{"type":"assistant","message":{"id":"msg_2","content":[{"type":"tool_use","id":"tu_2","name":"Bash","input":{"command":"scripts/cutout/target/release/cutout check scenes/owl.json"}}]}}"#,
            r#"{"type":"result","subtype":"success","is_error":false,"duration_ms":12345,"total_cost_usd":0.0412,"num_turns":3,"result":"Making the owl bob.","session_id":"abc-123"}"#,
        ]);
        assert_eq!(t.session.as_deref(), Some("abc-123"));
        assert!(t.got_result);
        assert_eq!(
            t.items,
            vec![
                Item::Text("Making the owl bob.".into()),
                Item::Tool { icon: ph::PENCIL_SIMPLE, label: "Edit scenes/owl.json".into() },
                Item::ToolErr("String not found in file".into()),
                Item::Tool { icon: ph::TERMINAL_WINDOW, label: "Bash scripts/cutout/target/release/cutout check scenes/owl.json".into() },
                Item::Done("12.3s · $0.041 · 3 turns".into()),
            ]
        );
    }

    #[test]
    fn falls_back_to_full_messages_without_partials() {
        let t = feed(&[
            r#"{"type":"assistant","message":{"id":"m","content":[{"type":"text","text":"Done."}]}}"#,
            r#"{"type":"result","is_error":false,"result":"Done.","session_id":"s2"}"#,
        ]);
        assert_eq!(t.items, vec![Item::Text("Done.".into())]);
        assert_eq!(t.session.as_deref(), Some("s2"));
    }

    #[test]
    fn errors_and_garbage() {
        let t = feed(&["not json at all", r#"{"type":"result","subtype":"error_during_execution","is_error":true,"session_id":"s3"}"#]);
        assert_eq!(t.items[0], Item::Note("not json at all".into()));
        assert_eq!(t.items[1], Item::Error("error_during_execution".into()));
    }

    #[test]
    fn prompt_has_context() {
        let cx = AiContext {
            root: "/repo".into(),
            scene_path: Some("/repo/scenes/owl.json".into()),
            t: 1.234,
            selected: Some(("owl".into(), "{\n  \"id\": \"owl\"\n}".into())),
            selected_keys: vec!["owl position key at 1.20s".into()],
            canvas: (1080, 1920),
            fps: 30.0,
        };
        let p = Ai::build_prompt("-make it bob", &cx);
        assert!(p.starts_with(" -make it bob"));
        assert!(p.contains("scene: scenes/owl.json"));
        assert!(p.contains("playhead: 1.23s · canvas 1080x1920 @ 30fps"));
        assert!(p.contains("selected keys: owl position key at 1.20s"));
    }
}
