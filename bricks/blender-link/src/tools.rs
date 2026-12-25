//! The bots' side. Looking runs at once; everything else asks, showing all of it.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use approval_port::fence_untrusted;
use async_trait::async_trait;
use base64::Engine as _;
use serde_json::{Value, json};
use turn_port::{ApprovalAnswer, ApprovalAsk, ApprovalAskPort, ToolContext, ToolDef, ToolOutput, ToolProviderPort};
use uuid::Uuid;

use crate::link::Blender;

/// The longest script a card shows, so the person can read all of it.
const LONGEST_SCRIPT: usize = 12_000;
const MOST_STEPS: usize = 100;
/// What a bot is shown of an answer.
const MOST_ANSWER: usize = 30_000;
const EXPORTS: [&str; 6] = ["glb", "gltf", "fbx", "obj", "stl", "usd"];
const QUICK: Duration = Duration::from_secs(30);
const CHANGE: Duration = Duration::from_secs(5 * 60);
const SLOW: Duration = Duration::from_secs(60 * 60);
const ASKS: &str = " The person sees exactly what you asked for and approves it first.";

/// Puts a picture on the Asset Bus: its name, kind and bytes; its id.
pub type KeepPicture = Arc<dyn Fn(&str, &str, &[u8]) -> Result<Uuid, String> + Send + Sync>;

pub struct BlenderTools {
    blender: Arc<Blender>,
    ask: Arc<dyn ApprovalAskPort>,
    keep: KeepPicture,
}

/// Object, file and material names come from files other people made.
fn fenced(v: &Value) -> String {
    let text = serde_json::to_string_pretty(v).unwrap_or_default();
    let text = if text.chars().count() > MOST_ANSWER { text.chars().take(MOST_ANSWER).collect::<String>() + "\n(cut short)" } else { text };
    fence_untrusted("Blender", &text)
}

fn stamp() -> String {
    chrono::Local::now().format("%Y-%m-%d_%H-%M-%S").to_string()
}

/// One change, in words and whole, for the card.
fn describe_step(s: &Value) -> String {
    let mut rest = s.as_object().cloned().unwrap_or_default();
    let action = rest.remove("action").and_then(|a| a.as_str().map(str::to_string)).unwrap_or_else(|| "?".into());
    format!("{action} {}", Value::Object(rest))
}

fn definitions() -> Vec<Value> {
    let vec3 = json!({ "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 });
    let step = json!({
        "type": "object",
        "description": "One change. action is one of: add (kind: cube, sphere, ico_sphere, cylinder, cone, plane, torus, monkey, empty, camera, light, text, image; with name, size, location, rotation in degrees, scale, collection; a light takes light: point/sun/spot/area, power, color; a camera takes lens, active: true; text takes text; image is a flat card showing the picture at path, a full path such as a ComfyUI result), transform (name, location, rotation, scale), delete (name), rename (name, to), duplicate (name, to, linked, location…), material (object, name, color as RGB(A) 0–1, texture: a picture's full path, metallic, roughness, emission, emissionStrength), parent (name, parent, or none to unparent), hide (name, hidden, render), frame (start, end, current), keyframe (name, at, what: data paths, location…), select (names).",
        "properties": {
            "action": { "type": "string", "enum": ["add", "transform", "delete", "rename", "duplicate", "material", "parent", "hide", "frame", "keyframe", "select"] },
            "kind": { "type": "string" },
            "name": { "type": "string" },
            "location": vec3,
            "rotation": vec3,
        },
        "required": ["action"],
    });
    vec![
        json!({
            "name": "blender_scene",
            "description": "What's open in Blender on this computer: the file, the scene's settings (frames, engine, resolution, camera) and its objects with where they are and their materials. Runs at once.",
            "inputSchema": { "type": "object", "properties": {} },
        }),
        json!({
            "name": "blender_object",
            "description": "One Blender object in detail: transforms, size, bounds, mesh counts, modifiers, materials, light or camera settings. Runs at once.",
            "inputSchema": { "type": "object", "properties": { "name": { "type": "string" } }, "required": ["name"] },
        }),
        json!({
            "name": "blender_look",
            "description": "A picture: what Blender's 3D viewport shows now (what: viewport), or the last picture you rendered (what: last_render). Runs at once.",
            "inputSchema": { "type": "object", "properties": { "what": { "type": "string", "enum": ["viewport", "last_render"] } } },
        }),
        json!({
            "name": "blender_change",
            "description": format!("Make and change objects in Blender: a list of steps done in order, as one change the person can undo with Ctrl+Z. Up to {MOST_STEPS} steps. Say in why what it's for.{ASKS}"),
            "inputSchema": { "type": "object", "properties": {
                "steps": { "type": "array", "items": step },
                "why": { "type": "string" },
            }, "required": ["steps"] },
        }),
        json!({
            "name": "blender_python",
            "description": format!("Run a Python script in Blender (bpy, mathutils, C = context, D = data are ready). print() and a variable named result come back to you. For what blender_change can't do. Under {LONGEST_SCRIPT} characters, written plainly so the person can read it.{ASKS}"),
            "inputSchema": { "type": "object", "properties": {
                "code": { "type": "string" },
                "why": { "type": "string" },
            }, "required": ["code"] },
        }),
        json!({
            "name": "blender_render",
            "description": format!("Render a picture from the scene's camera with its own render settings (Catbot keeps the picture; see it with blender_look what: last_render). frame picks the frame; percent shrinks it (e.g. 50 for a quick look).{ASKS}"),
            "inputSchema": { "type": "object", "properties": {
                "frame": { "type": "integer" },
                "percent": { "type": "integer", "minimum": 1, "maximum": 100 },
            } },
        }),
        json!({
            "name": "blender_save",
            "description": format!("Save the .blend (kind: blend; with no path it saves where it already is), or export to glb, gltf, fbx, obj, stl or usd. path is a full path on this computer; with none, Catbot picks one in its Blender folder. selectedOnly exports only what's selected.{ASKS}"),
            "inputSchema": { "type": "object", "properties": {
                "kind": { "type": "string", "enum": ["blend", "glb", "gltf", "fbx", "obj", "stl", "usd"] },
                "path": { "type": "string" },
                "selectedOnly": { "type": "boolean" },
            }, "required": ["kind"] },
        }),
    ]
}

/// What a call would do: the request for the add-on, and the card.
struct Plan {
    op: &'static str,
    args: Value,
    title: String,
    lines: Vec<String>,
}

impl BlenderTools {
    pub fn new(blender: Arc<Blender>, ask: Arc<dyn ApprovalAskPort>, keep: KeepPicture) -> Self {
        Self { blender, ask, keep }
    }

    fn folder(&self, part: &str) -> PathBuf {
        self.blender.dir.join(part)
    }

    /// The newest picture in Catbot's renders folder.
    fn last_render(&self) -> Option<PathBuf> {
        std::fs::read_dir(self.folder("renders")).ok()?.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "png")).max_by_key(|e| e.metadata().and_then(|m| m.modified()).ok()).map(|e| e.path())
    }

    fn plan(&self, tool: &str, args: &Value) -> Result<Plan, String> {
        match tool {
            "blender_change" => {
                let steps = args["steps"].as_array().filter(|s| !s.is_empty()).ok_or("give steps: a list of changes")?;
                if steps.len() > MOST_STEPS {
                    return Err(format!("at most {MOST_STEPS} steps at once"));
                }
                let lines = steps.iter().enumerate().map(|(i, s)| format!("{}. {}", i + 1, describe_step(s))).collect();
                Ok(Plan { op: "change", args: json!({ "steps": steps }), title: format!("Change things in Blender ({} step{})", steps.len(), if steps.len() == 1 { "" } else { "s" }), lines })
            }
            "blender_python" => {
                let code = args["code"].as_str().filter(|c| !c.trim().is_empty()).ok_or("there's no code")?;
                if code.chars().count() > LONGEST_SCRIPT {
                    return Err(format!("keep a script under {LONGEST_SCRIPT} characters so the person can read it; split it up"));
                }
                Ok(Plan { op: "python", args: json!({ "code": code }), title: "Run a Python script in Blender (it can do anything you can on this computer)".into(), lines: vec![code.into()] })
            }
            "blender_render" => {
                let path = self.folder("renders").join(format!("{}.png", stamp()));
                let (mut asked, mut lines) = (json!({ "path": path }), vec![format!("Saved to {}", path.display())]);
                if let Some(f) = args["frame"].as_i64() {
                    asked["frame"] = json!(f);
                    lines.push(format!("Frame {f}"));
                }
                if let Some(p) = args["percent"].as_i64().map(|p| p.clamp(1, 100)) {
                    asked["percent"] = json!(p);
                    lines.push(format!("At {p}% size"));
                }
                Ok(Plan { op: "render", args: asked, title: "Render in Blender".into(), lines })
            }
            "blender_save" => {
                let kind = args["kind"].as_str().unwrap_or("blend").to_lowercase();
                if kind != "blend" && !EXPORTS.contains(&kind.as_str()) {
                    return Err(format!("kind is blend or one of {}", EXPORTS.join(", ")));
                }
                let path = match args["path"].as_str().map(str::trim).filter(|p| !p.is_empty()) {
                    Some(p) => {
                        let p = PathBuf::from(p);
                        if !p.is_absolute() || p.components().any(|c| c == std::path::Component::ParentDir) {
                            return Err("give a full path (from the top of the drive), or none".into());
                        }
                        if p.extension().and_then(|x| x.to_str()).map(str::to_lowercase).as_deref() != Some(kind.as_str()) {
                            return Err(format!("a {kind} file's name ends .{kind}"));
                        }
                        Some(p)
                    }
                    // A .blend with no path saves where it is; an export goes in Catbot's folder.
                    None if kind == "blend" => None,
                    None => Some(self.folder("files").join(format!("{}.{kind}", stamp()))),
                };
                let what = if kind == "blend" { "Save the .blend".to_string() } else { format!("Export as {kind}") };
                let mut asked = json!({ "kind": kind });
                let mut lines = vec![match &path {
                    Some(p) => format!("{what} to {}", p.display()),
                    None => format!("{what} where it already is"),
                }];
                if let Some(p) = &path {
                    asked["path"] = json!(p);
                    if p.exists() {
                        lines.push("That file is there already and will be replaced".into());
                    }
                }
                if args["selectedOnly"] == true {
                    asked["selectedOnly"] = json!(true);
                    lines.push("Only what's selected".into());
                }
                Ok(Plan { op: "save", args: asked, title: format!("{what} in Blender"), lines })
            }
            other => Err(format!("unknown Blender tool {other}")),
        }
    }

    async fn look(&self, what: &str) -> Result<ToolOutput, String> {
        let (asked, said) = if what == "last_render" {
            let path = self.last_render().ok_or("nothing has been rendered yet (blender_render)")?;
            (json!({ "path": path }), format!("The last render ({}).", path.display()))
        } else {
            (json!({}), "Blender's 3D viewport now.".into())
        };
        let pic = self.blender.ask("look", asked, QUICK).await?;
        let bytes = base64::engine::general_purpose::STANDARD.decode(pic["data"].as_str().unwrap_or_default()).map_err(|_| "Blender's picture didn't read")?;
        let (name, mime) = if pic["mimeType"] == "image/png" { ("blender.png", "image/png") } else { ("blender.jpg", "image/jpeg") };
        Ok(ToolOutput { ok: true, text: said, assets: vec![(self.keep)(name, mime, &bytes)?] })
    }

    async fn work(&self, ctx: &ToolContext, tool: &str, args: &Value) -> Result<ToolOutput, String> {
        if !self.blender.has(&ctx.bot_id) {
            return Err("Blender isn't switched on for you".into());
        }
        match tool {
            "blender_scene" => return self.blender.ask("scene", json!({}), QUICK).await.map(|v| ToolOutput::ok(fenced(&v))),
            "blender_object" => return self.blender.ask("object", json!({ "name": args["name"] }), QUICK).await.map(|v| ToolOutput::ok(fenced(&v))),
            "blender_look" => return self.look(args["what"].as_str().unwrap_or("viewport")).await,
            _ => {}
        }
        let mut plan = self.plan(tool, args)?;
        if let Some(why) = args["why"].as_str().map(str::trim).filter(|w| !w.is_empty()) {
            plan.lines.insert(0, format!("Why: {why}\n"));
        }
        let ask = ApprovalAsk {
            ask_id: Uuid::new_v4(),
            turn_id: ctx.turn_id,
            thread_id: ctx.thread_id,
            bot_id: ctx.bot_id.clone(),
            action_kind: format!("blender.{}", plan.op),
            summary: plan.title,
            detail: plan.lines.join("\n"),
            choices: vec![],
        };
        match self.ask.ask(ask).await {
            answer if answer.allows() => {}
            ApprovalAnswer::Deny { reason: Some(why) } => return Err(format!("The person said no: {why}")),
            _ => return Err("The person said no. Don't ask again unless they bring it up.".into()),
        }
        if !self.blender.has(&ctx.bot_id) {
            return Err("Blender was switched off for you meanwhile, so nothing was done".into());
        }
        let done = self.blender.ask(plan.op, plan.args, if plan.op == "render" { SLOW } else { CHANGE }).await?;
        if plan.op == "render" {
            let path = PathBuf::from(done["path"].as_str().unwrap_or_default());
            let assets = self.kept(&path).into_iter().collect();
            return Ok(ToolOutput { ok: true, text: format!("Rendered in {} seconds ({}) to {}. It's shown in the chat.", done["seconds"], done["engine"].as_str().unwrap_or("?"), path.display()), assets });
        }
        Ok(ToolOutput::ok(format!("Done.\n{}", fenced(&done))))
    }

    /// A render on the Asset Bus, when it's where Catbot asked for it.
    fn kept(&self, path: &Path) -> Option<Uuid> {
        let real = path.canonicalize().ok()?;
        if !real.starts_with(self.folder("renders").canonicalize().ok()?) {
            return None;
        }
        (self.keep)(real.file_name()?.to_str()?, "image/png", &std::fs::read(&real).ok()?).ok()
    }
}

#[async_trait]
impl ToolProviderPort for BlenderTools {
    fn provider_id(&self) -> &str {
        "blender-link"
    }

    async fn tools(&self, ctx: &ToolContext) -> Vec<ToolDef> {
        if !self.blender.has(&ctx.bot_id) {
            return vec![];
        }
        let word = |v: &Value| v.as_str().unwrap_or_default().to_string();
        definitions().iter().map(|d| ToolDef { name: word(&d["name"]), description: word(&d["description"]), parameters: d["inputSchema"].clone() }).collect()
    }

    async fn call(&self, ctx: &ToolContext, tool: &str, args: &Value) -> ToolOutput {
        self.work(ctx, tool, args).await.unwrap_or_else(ToolOutput::failed)
    }
}
