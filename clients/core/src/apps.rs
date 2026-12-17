//! Opening an app by name: which of the installed apps a name means. The
//! names are in the computer's language, and a model may misspell one or use
//! the program's own name, so a near match counts when only one app fits.

/// An installed app: the name the system shows, and what opens it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct App {
    pub name: String,
    pub id: String,
}

/// The apps the system lists, and how to open one of them or a web page.
pub trait Apps {
    fn list(&mut self) -> Vec<App>;
    /// Open it and wait, for a few seconds at most, until its window is in
    /// front.
    fn open(&mut self, id: &str) -> Result<(), String>;
}

/// A web address that may be handed to the system: nothing but http(s), and
/// no character that could end the address.
pub fn is_web_link(s: &str) -> bool {
    let low = s.to_ascii_lowercase();
    let host = low.strip_prefix("https://").or_else(|| low.strip_prefix("http://"));
    host.is_some_and(|h| h.starts_with(|c: char| c.is_alphanumeric()))
        && !s
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || "\"'\\<>`|^{}".contains(c))
}

fn plain(s: &str) -> String {
    let low = s.trim().to_lowercase();
    let low = low.strip_suffix(".exe").unwrap_or(&low);
    low.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The program's own name in an id: "notepad" in
/// `Microsoft.WindowsNotepad_8wekyb3d8bbwe!App`, "cmd" in `{…}\cmd.exe`.
fn program(id: &str) -> String {
    let last = id.rsplit(['\\', '/']).next().unwrap_or(id);
    let name = if let Some(exe) = last.to_ascii_lowercase().strip_suffix(".exe") {
        exe.to_string()
    } else {
        let package = last.split(['!', '_']).next().unwrap_or(last);
        package.rsplit('.').next().unwrap_or(package).to_lowercase()
    };
    name.strip_prefix("windows").unwrap_or(&name).to_string()
}

fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.chars().enumerate() {
        let mut corner = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let here = (corner + usize::from(x != *y)).min(row[j] + 1).min(row[j + 1] + 1);
            corner = std::mem::replace(&mut row[j + 1], here);
        }
    }
    row[b.len()]
}

/// The app `name` means, or the names closest to it.
pub fn find<'a>(apps: &'a [App], name: &str) -> Result<&'a App, Vec<&'a str>> {
    let want = plain(name);
    if want.is_empty() {
        return Err(Vec::new());
    }
    if let Some(a) = apps.iter().find(|a| plain(&a.name) == want) {
        return Ok(a);
    }
    let only = |hits: Vec<&'a App>| if hits.len() == 1 { hits.first().copied() } else { None };
    if let Some(a) = only(apps.iter().filter(|a| program(&a.id) == want).collect()) {
        return Ok(a);
    }
    let words = format!(" {want} ");
    if let Some(a) = only(
        apps.iter()
            .filter(|a| format!(" {} ", plain(&a.name)).contains(&words))
            .collect(),
    ) {
        return Ok(a);
    }
    let mut near: Vec<(usize, &App)> = apps.iter().map(|a| (distance(&want, &plain(&a.name)), a)).collect();
    near.sort_by_key(|(d, _)| *d);
    if let Some((d, a)) = near.first()
        && *d <= want.chars().count() / 4
        && near.get(1).is_none_or(|(next, _)| next > d)
    {
        return Ok(a);
    }
    let shares = |a: &App| {
        plain(&a.name)
            .split(' ')
            .any(|w| w.len() > 2 && want.split(' ').any(|x| x == w))
    };
    let mut close: Vec<&str> = apps.iter().filter(|a| shares(a)).map(|a| a.name.as_str()).collect();
    for (_, a) in &near {
        if !close.contains(&a.name.as_str()) {
            close.push(&a.name);
        }
    }
    close.truncate(5);
    Err(close)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apps() -> Vec<App> {
        [
            ("Blocco note", "Microsoft.WindowsNotepad_8wekyb3d8bbwe!App"),
            ("Calcolatrice", "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"),
            ("Google Chrome", "Chrome"),
            ("Prompt dei comandi", r"{1AC14E77}\cmd.exe"),
            ("Python 3.13 (64-bit)", r"C:\Python313\python.exe"),
            ("Python 3.14", r"C:\Python314\python.exe"),
            ("Strumento di cattura", "Microsoft.ScreenSketch_8wekyb3d8bbwe!App"),
            ("Visual Studio", "VisualStudio.0197c3a5"),
            ("Visual Studio Code", "Microsoft.VisualStudioCode"),
            ("Word", "Microsoft.Office.WINWORD.EXE.15"),
        ]
        .map(|(name, id)| App {
            name: name.into(),
            id: id.into(),
        })
        .to_vec()
    }

    #[test]
    fn a_name_finds_its_app() {
        let apps = apps();
        for (said, want) in [
            ("Blocco note", "Blocco note"),
            ("bloco note", "Blocco note"),
            ("Bloccо-note ", "Blocco note"), // a Cyrillic o: one letter off
            ("notepad.exe", "Blocco note"),
            ("Calculator", "Calcolatrice"),
            ("calcolatrice", "Calcolatrice"),
            ("Chrome", "Google Chrome"),
            ("cmd", "Prompt dei comandi"),
            ("Visual Studio", "Visual Studio"),
            ("word", "Word"),
        ] {
            assert_eq!(find(&apps, said).map(|a| a.name.as_str()), Ok(want), "{said}");
        }
    }

    #[test]
    fn a_name_that_fits_none_or_several_is_not_guessed() {
        let apps = apps();
        assert_eq!(
            find(&apps, "Python").unwrap_err()[..2],
            ["Python 3.13 (64-bit)", "Python 3.14"]
        );
        assert!(find(&apps, "Bloco de notas").is_err());
        assert!(find(&apps, "Wordle").is_err());
        assert!(find(&apps, " . ").is_err());
    }

    #[test]
    fn only_web_links_are_links() {
        assert!(is_web_link("https://example.com/a?b=c%20d#e"));
        for s in [
            "file:///c:/x.exe",
            "javascript:1",
            "https://",
            "https:// x",
            "https://a\" b",
            "example.com",
            "ms-settings:",
        ] {
            assert!(!is_web_link(s), "{s}");
        }
    }
}
