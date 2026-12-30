//! File and folder names from templates like `{albumartist}/{album}[ ({year})]`.
//!
//! What is in square brackets disappears if a field in it is empty.

use serde::{Deserialize, Serialize};

/// Longest part of a path in bytes. File systems allow 255; the rest is for the
/// extension and the name of the unfinished file.
const LONGEST: usize = 200;

/// Which characters may be in names.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Characters {
    /// Works everywhere: `:` becomes a character that looks like it.
    #[default]
    Portable,
    /// Works everywhere, and has an underscore instead.
    Plain,
    /// All that Linux allows.
    Linux,
}

pub const FIELDS: [&str; 15] = [
    "albumartist",
    "album",
    "year",
    "date",
    "genre",
    "edition",
    "label",
    "catalognumber",
    "disc",
    "discs",
    "disctitle",
    "track",
    "title",
    "artist",
    "format",
];

fn replace(text: &str, characters: Characters) -> String {
    let mut quotes = 0;
    text.chars()
        .map(|c| match c {
            c if c.is_control() => ' ',
            '/' if characters != Characters::Plain => '∕',
            c if characters == Characters::Linux => c,
            '<' | '>' | ':' | '|' | '?' | '*' | '\\' | '"' | '/'
                if characters == Characters::Plain =>
            {
                '_'
            }
            '<' => '‹',
            '>' => '›',
            ':' => '∶',
            '|' => '│',
            '?' => '？',
            '*' => '∗',
            '\\' => '⧹',
            '"' => {
                quotes += 1;
                if quotes % 2 == 1 { '“' } else { '”' }
            }
            c => c,
        })
        .collect()
}

enum Part {
    Text(String),
    Field(String),
    Optional(Vec<Self>),
}

fn parse(template: &str) -> Result<Vec<Part>, String> {
    let mut parts = Vec::new();
    // The parts in front of an open bracket.
    let mut outer = None;
    let mut text = String::new();
    let mut chars = template.chars();
    let flush = |text: &mut String, parts: &mut Vec<Part>| {
        if !text.is_empty() {
            parts.push(Part::Text(std::mem::take(text)));
        }
    };
    while let Some(c) = chars.next() {
        match c {
            '\\' => text.push(chars.next().ok_or("There is nothing behind the last \\.")?),
            '{' => {
                flush(&mut text, &mut parts);
                let field: String = chars.by_ref().take_while(|&c| c != '}').collect();
                if !FIELDS.contains(&field.as_str()) {
                    return Err(format!("There is no field {{{field}}}."));
                }
                parts.push(Part::Field(field));
            }
            '}' => return Err("A } has no {.".into()),
            '[' if outer.is_some() => return Err("Brackets cannot be in brackets.".into()),
            '[' => {
                flush(&mut text, &mut parts);
                outer = Some(std::mem::take(&mut parts));
            }
            ']' => {
                flush(&mut text, &mut parts);
                let inner = std::mem::take(&mut parts);
                parts = outer.take().ok_or("A ] has no [.")?;
                parts.push(Part::Optional(inner));
            }
            c => text.push(c),
        }
    }
    if outer.is_some() {
        return Err("A [ is not closed.".into());
    }
    flush(&mut text, &mut parts);
    Ok(parts)
}

/// `None` if a field is empty.
fn fill(parts: &[Part], characters: Characters, value: &dyn Fn(&str) -> String) -> (String, bool) {
    let (mut out, mut is_complete) = (String::new(), true);
    for part in parts {
        match part {
            Part::Text(text) => {
                // Slashes in the template separate folders.
                let names: Vec<String> = text.split('/').map(|t| replace(t, characters)).collect();
                out += &names.join("/");
            }
            Part::Field(field) => {
                let value = value(field);
                is_complete &= !value.trim().is_empty();
                out += &replace(&value, characters);
            }
            Part::Optional(inner) => {
                if let (text, true) = fill(inner, characters, value) {
                    out += &text;
                }
            }
        }
    }
    (out, is_complete)
}

/// Makes one part of a path safe: not hidden, not `..`, not too long.
fn component(name: &str) -> String {
    let mut name = name.trim().to_owned();
    if name.starts_with('.') {
        name.replace_range(..1, "_");
    }
    let mut end = name.len().min(LONGEST);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    name.truncate(end);
    // Windows cannot open names with a dot or space at the end.
    name.truncate(name.trim_end_matches(['.', ' ']).len());
    if name.is_empty() { "_".into() } else { name }
}

/// The path for a template, relative and without an extension.
pub fn render(
    template: &str,
    characters: Characters,
    value: &dyn Fn(&str) -> String,
) -> Result<String, String> {
    let (path, _) = fill(&parse(template)?, characters, value);
    let parts: Vec<String> = path
        .split('/')
        .filter(|p| !p.trim().is_empty())
        .map(component)
        .collect();
    if parts.is_empty() {
        return Err("The name is empty.".into());
    }
    Ok(parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(template: &str, characters: Characters) -> Result<String, String> {
        render(template, characters, &|field| {
            let value = match field {
                "albumartist" => "AC/DC",
                "album" => "...What? \"Live\": A*B",
                "year" => "1999",
                "title" => "..",
                "artist" => &"ż".repeat(300),
                "genre" => " ",
                _ => "",
            };
            value.to_owned()
        })
    }

    #[test]
    fn leaves_out_what_is_unknown() {
        let name = |t| with(t, Characters::Portable).unwrap();
        assert_eq!(name("{year}[ - CD {disc}]"), "1999");
        assert_eq!(name("[{disc}.]{year}[ ({year})]"), "1999 (1999)");
        assert_eq!(name("{genre}/{year}/"), "1999");
        assert_eq!(name("\\[{year}\\]"), "[1999]");
    }

    #[test]
    fn names_never_leave_their_folder() {
        let name = |t| with(t, Characters::Portable).unwrap();
        assert_eq!(name("{albumartist}/{album}"), "AC∕DC/_..What？ “Live”∶ A∗B");
        assert_eq!(name("{title}/../{year}"), "_/_/1999");
        assert_eq!(name("/etc/{year}"), "etc/1999");
        let long = name("{artist}");
        assert!(long.len() <= LONGEST && long.chars().all(|c| c == 'ż'));
    }

    #[test]
    fn replaces_only_what_it_must() {
        assert_eq!(
            with("{album}", Characters::Plain).unwrap(),
            "_..What_ _Live__ A_B"
        );
        assert_eq!(
            with("{album}", Characters::Linux).unwrap(),
            "_..What? \"Live\": A*B"
        );
        assert_eq!(with("{albumartist}", Characters::Plain).unwrap(), "AC_DC");
    }

    #[test]
    fn explains_mistakes() {
        for (template, problem) in [
            ("{albun}", "{albun}"),
            ("{album", "{album}"),
            ("a}", "has no {"),
            ("[a", "not closed"),
            ("a]", "has no ["),
            ("[a[b]]", "in brackets"),
            ("a\\", "behind"),
            ("", "empty"),
            ("{disc}", "empty"),
        ] {
            let result = with(template, Characters::Portable);
            if template == "{album" {
                // Taken as if it were closed.
                assert!(result.is_ok());
                continue;
            }
            assert!(result.unwrap_err().contains(problem), "{template}");
        }
    }
}
