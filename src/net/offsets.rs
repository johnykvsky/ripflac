//! The list of drive offsets that `AccurateRip` publishes.

use super::Found;

/// Only letters and digits, and the maker as the list spells it.
fn normalise(name: &str) -> String {
    let name: String = name
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect::<String>()
        .to_ascii_uppercase();
    // Stated on the page of the list.
    for (drive, list) in [
        ("HLDTST", "LGELECTRONICS"),
        ("MATSHITA", "PANASONIC"),
        ("JLMS", "LITEON"),
    ] {
        if let Some(rest) = name.strip_prefix(drive) {
            return format!("{list}{rest}");
        }
    }
    name
}

/// The text of the cells of all rows.
fn rows(page: &str) -> impl Iterator<Item = Vec<String>> + '_ {
    page.split("<tr").skip(1).map(|row| {
        row.split("<td")
            .skip(1)
            .map(|cell| {
                // Between the tags.
                let cell = cell.split_once('>').map_or("", |(_, text)| text);
                cell.split('<')
                    .enumerate()
                    .map(|(i, part)| {
                        if i == 0 {
                            part
                        } else {
                            part.split_once('>').map_or("", |(_, text)| text)
                        }
                    })
                    .collect::<String>()
                    .trim()
                    .to_owned()
            })
            .collect()
    })
}

/// `name` is maker and model, without the firmware.
fn find(page: &str, name: &str) -> Result<Option<i32>, String> {
    let wanted = normalise(name);
    let mut is_list = false;
    for row in rows(page) {
        let [drive, offset, ..] = row.as_slice() else {
            continue;
        };
        let offset = offset.parse::<i32>().ok();
        is_list |= offset.is_some();
        // Drives without a constant offset are in the list without a number.
        if !wanted.is_empty() && normalise(drive) == wanted {
            return Ok(offset);
        }
    }
    if is_list {
        Ok(None)
    } else {
        Err("the list of drive offsets has a new format".into())
    }
}

pub fn look_up(name: &str) -> Found<i32> {
    let page = super::get("http://www.accuraterip.com/driveoffsets.htm", 16 << 20);
    Found::from_answer(page, |data| find(&String::from_utf8_lossy(data), name))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = r##"<table><tr><td>CD Drive</td><td>Correction Offset</td></tr>
<tr>
<td bgcolor="#F4F4F4"><font face="Arial" size="2">LG Electronics - DVDRAM GH24NSD1</font></td>
<td align="center"><font face="Arial" size="2">+6</font></td>
<td align="center"><font size="2">2300</font></td></tr>
<tr><td><font>PIONEER  - BD-RW   BDR-209D</font></td><td><font>+667</font></td></tr>
<tr><td><font>ASUS     - SBC-06D2X-U</font></td><td><font>[Purged]</font></td></tr>
<tr><td><font>TEAC - OLD</font></td><td><font>-1164</font></td></tr></table>"##;

    #[test]
    fn finds_drives_by_their_own_name() {
        for (name, offset) in [
            ("HL-DT-ST - DVDRAM GH24NSD1", Some(6)),
            ("PIONEER - BD-RW BDR-209D", Some(667)),
            ("ASUS - SBC-06D2X-U", None),
            ("TEAC OLD", Some(-1164)),
            ("PIONEER - BD-RW BDR-209", None),
            ("", None),
        ] {
            assert_eq!(find(PAGE, name), Ok(offset), "{name}");
        }
        assert!(find("<html>moved</html>", "TEAC OLD").is_err());
    }
}
