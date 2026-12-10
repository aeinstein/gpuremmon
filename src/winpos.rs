//! Gespeicherte Fensterposition/-größe des Desktop-Widgets
//! (`%APPDATA%\gpuremmon\widget-<host>.txt`, Inhalt: `x y w h locked`).

use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Saved {
    /// Äußere Position (logische Punkte)
    pub pos: [f32; 2],
    /// Innere Größe (logische Punkte)
    pub size: [f32; 2],
    pub locked: bool,
}

fn path(host: &str) -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from))
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    let safe: String = host
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    Some(base.join("gpuremmon").join(format!("widget-{safe}.txt")))
}

pub fn load(host: &str) -> Option<Saved> {
    let s = std::fs::read_to_string(path(host)?).ok()?;
    let v: Vec<&str> = s.split_whitespace().collect();
    let f = |i: usize| v.get(i)?.parse::<f32>().ok();
    Some(Saved {
        pos: [f(0)?, f(1)?],
        size: [f(2)?, f(3)?],
        locked: v.get(4).is_some_and(|x| *x == "1"),
    })
}

pub fn save(host: &str, s: &Saved) {
    let Some(p) = path(host) else { return };
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(
        p,
        format!(
            "{} {} {} {} {}\n",
            s.pos[0].round(),
            s.pos[1].round(),
            s.size[0].round(),
            s.size[1].round(),
            u8::from(s.locked)
        ),
    );
}
