//! An AI draws by writing SVG, rendered here with nothing to install.

use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use resvg::{tiny_skia, usvg};

use crate::{Drawer, Drawn};

/// Asks an AI one thing, with no tools: the words it answers.
#[async_trait]
pub trait AskOnce: Send + Sync {
    /// Its name for the person, or None when it isn't signed in.
    fn name(&self) -> Option<String>;
    async fn ask(&self, system: &str, prompt: &str) -> Result<String, String>;
}

pub struct SvgDrawer(pub Arc<dyn AskOnce>);

const SYSTEM: &str = "You draw pictures as SVG. Answer with one complete, self-contained <svg> element (with a viewBox, \
    about 1024 units wide) and nothing else: no explanation, no Markdown fences, no external images or fonts.";

#[async_trait]
impl Drawer for SvgDrawer {
    fn id(&self) -> &str {
        "svg"
    }

    fn label(&self, _model: Option<&str>) -> Option<String> {
        self.0.name().map(|n| format!("{n}, drawing in SVG"))
    }

    async fn draw(&self, _bot_id: &str, _model: Option<&str>, prompt: &str) -> Result<Drawn, String> {
        let reply = self.0.ask(SYSTEM, &format!("Draw this picture: {prompt}")).await?;
        let svg = svg_in(&reply).ok_or("the answer had no SVG in it")?.to_string();
        let bytes = tokio::task::spawn_blocking(move || render(&svg)).await.map_err(|_| "the SVG couldn't be drawn")??;
        Ok(Drawn::Bytes { mime: "image/png".into(), bytes })
    }
}

/// The `<svg …>…</svg>` in an answer.
fn svg_in(reply: &str) -> Option<&str> {
    let start = reply.find("<svg")?;
    let end = reply.rfind("</svg>")? + "</svg>".len();
    (end > start).then(|| &reply[start..end])
}

/// An SVG as a PNG, 1024 pixels on its longer side.
fn render(svg: &str) -> Result<Vec<u8>, String> {
    // Looking through the font folders takes a while, so it's done once.
    static FONTS: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    let fonts = FONTS.get_or_init(|| {
        let mut db = usvg::fontdb::Database::new();
        db.load_system_fonts();
        Arc::new(db)
    });
    let mut options = usvg::Options { fontdb: Arc::clone(fonts), ..Default::default() };
    // An <image href="/home/…"> would put a file of the person's into the picture.
    options.image_href_resolver.resolve_string = Box::new(|_, _| None);
    let tree = usvg::Tree::from_str(svg, &options).map_err(|e| format!("the SVG didn't read ({e})"))?;
    let size = tree.size();
    let scale = 1024.0 / size.width().max(size.height()).max(1.0);
    let pixels = |side: f32| (side * scale).ceil().clamp(1.0, 1024.0) as u32;
    let mut picture = tiny_skia::Pixmap::new(pixels(size.width()), pixels(size.height())).ok_or("the picture is too big")?;
    picture.fill(tiny_skia::Color::WHITE);
    resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut picture.as_mut());
    picture.encode_png().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn svg_is_found_and_drawn_and_reads_no_file() {
        let svg = |inside: &str| format!("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 100 50\">{inside}</svg>");
        let red = svg("<rect width=\"100\" height=\"50\" fill=\"red\"/>");
        let reply = format!("Sure!\n```svg\n{red}\n```");
        let red = render(svg_in(&reply).unwrap()).unwrap();
        assert_eq!(&red[1..4], b"PNG");
        assert!(render("<svg").is_err());

        let file = std::env::temp_dir().join(format!("catbot-svg-{}.png", uuid::Uuid::new_v4()));
        std::fs::write(&file, &red).unwrap();
        let sly = render(&svg(&format!("<image href=\"{}\" width=\"100\" height=\"50\"/>", file.display()))).unwrap();
        std::fs::remove_file(&file).unwrap();
        assert_eq!(sly, render(&svg("")).unwrap(), "a file's picture stays out");
    }
}
