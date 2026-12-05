//! The tiles' icons: themed icons as Sal images, as the launcher draws its preview's icon (LA9:
//! a themed icon only, never a file or bytes an entry names).

use std::collections::HashMap;
use std::path::Path;

use athanor_sal::{IconTheme, Image, Rgba, FALLBACK_ICON};
use gio::prelude::*;

/// Themed icons as images, kept by their names, size and scale until the look changes.
pub struct Icons {
    theme: IconTheme,
    /// What a symbolic icon is tinted with: the panel's text.
    ink: Rgba,
    cache: HashMap<(String, u16, u16), Option<Image>>,
}

impl Icons {
    pub fn new(theme: &str, ink: Rgba) -> Icons {
        Icons {
            theme: IconTheme::system(theme),
            ink,
            cache: HashMap::new(),
        }
    }

    /// Forgets the images, tinted with the old ink.
    pub fn reset(&mut self, ink: Rgba) {
        self.ink = ink;
        self.cache.clear();
    }

    /// The first of `icon`'s names the theme has, at `size` logical pixels and `scale`, or the
    /// theme's fallback, as GTK draws a themed icon. `None` when neither is found or the file
    /// does not read; only a themed icon has names (LA9).
    pub fn image(&mut self, icon: &gio::Icon, size: u16, scale: u16) -> Option<Image> {
        let names: Vec<String> = icon
            .downcast_ref::<gio::ThemedIcon>()
            .map(|themed| themed.names().iter().map(ToString::to_string).collect())
            .unwrap_or_default();
        let key = (names.join("\n"), size, scale);
        if let Some(image) = self.cache.get(&key) {
            return image.clone();
        }
        let path = names
            .iter()
            .map(String::as_str)
            .chain([FALLBACK_ICON])
            .find_map(|name| self.theme.lookup(name, size, scale));
        let image = path.and_then(|path| {
            match Image::from_file(&path, size.saturating_mul(scale.max(1))) {
                Ok(image) if symbolic(&path) => Some(image.tinted(self.ink)),
                Ok(image) => Some(image),
                Err(err) => {
                    tracing::warn!(path = %path.display(), error = %err, "the icon does not read");
                    None
                }
            }
        });
        self.cache.insert(key, image.clone());
        image
    }
}

/// A symbolic icon takes the colour of the text, as GTK recolours it.
fn symbolic(path: &Path) -> bool {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .is_some_and(|stem| stem.ends_with("-symbolic"))
}
