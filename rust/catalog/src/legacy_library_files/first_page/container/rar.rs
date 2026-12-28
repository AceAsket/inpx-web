use std::fs::File;
use std::io::{BufWriter, Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use super::{Content, FBD_LIMIT, MAX_ENTRIES, MAX_INPUT_BYTES, Members, Result, embedded};
use crate::book_conversion::{Tool, run_bounded_output};

const LIST_LIMIT: u64 = 2 * 1024 * 1024;

// 7-Zip's technical listing is text. Treat every field as untrusted and
// enforce byte limits again on stdout. Never extract paths to the filesystem.
fn parse_listing(list: &str) -> Option<Members> {
    let mut members = Members::default();
    for (index, entry) in list
        .split("\n\n")
        .filter(|item| !item.is_empty())
        .enumerate()
    {
        if index >= MAX_ENTRIES {
            return None;
        }
        let mut lines = entry.lines();
        let name = lines.next()?.strip_prefix("Path = ")?;
        if name.starts_with(['@', '-', '/', '\\'])
            || name.contains([':', '*', '?'])
            || name.chars().any(char::is_control)
            || name
                .split(['/', '\\'])
                .any(|s| matches!(s, "" | "." | ".."))
        {
            continue;
        }
        let mut size = None;
        let mut skip = false;
        for line in lines {
            if let Some(len) = line.strip_prefix("Size = ") {
                size = len.parse::<u64>().ok();
            }
            // RAR5 lists empty link fields even on regular files.
            if matches!(
                line,
                "Folder = +"
                    | "Alternate Stream = +"
                    | "Encrypted = +"
                    | "Split Before = +"
                    | "Split After = +"
            ) || matches!(
                line.split_once(" = "),
                Some(("Symbolic Link" | "Hard Link" | "Copy Link", target)) if !target.is_empty()
            ) {
                skip = true;
            }
        }
        if !skip && size.is_some_and(|len| len <= MAX_INPUT_BYTES) {
            members.add(name);
        }
    }
    Some(members)
}

pub(in super::super) fn rar_cover(
    dir: &Path,
    tool: Option<&Tool>,
    pdf_enabled: bool,
) -> Result<Option<Content>> {
    let Some(tool) = tool else { return Ok(None) };
    let mut header = [0; 8];
    if File::open(dir.join("book.rar"))?
        .read_exact(&mut header)
        .is_err()
    {
        return Ok(None);
    }
    let format = match &header {
        b"Rar!\x1a\x07\x01\x00" => "-tRar5",
        h if h.starts_with(b"Rar!\x1a\x07\0") => "-tRar",
        _ => return Ok(None),
    };
    let deadline = Instant::now() + Duration::from_secs(30);
    let command = |args: &[&str]| {
        let mut cmd = tool.command(dir);
        cmd.args(args).args([
            format,
            "-bd",
            "-sccUTF-8",
            "-spd",
            "-ssc",
            "-p-",
            "--",
            "book.rar",
        ]);
        cmd
    };
    let mut listing = Vec::new();
    let Ok(Some(_)) = run_bounded_output(
        command(&["l", "-ba", "-slt"]),
        &mut listing,
        LIST_LIMIT,
        deadline,
    ) else {
        return Ok(None);
    };
    let Some(members) = std::str::from_utf8(&listing)
        .ok()
        .and_then(|s| parse_listing(&s.replace("\r\n", "\n")))
    else {
        return Ok(None);
    };
    let extract = |name: &str| {
        let mut cmd = command(&["x", "-so"]);
        cmd.arg(name);
        cmd
    };
    let mut bytes = Vec::new();
    if let Some(name) = members.description()
        && let Ok(Some(_)) = run_bounded_output(extract(name), &mut bytes, FBD_LIMIT, deadline)
        && let Some(image) = embedded(&bytes)
    {
        return Ok(Some(Content::Cover(image)));
    }
    let Some((name, output)) = members.scan else {
        return Ok(None);
    };
    if output == "book.pdf" && !pdf_enabled {
        return Ok(None);
    }
    let mut file = BufWriter::new(File::create_new(dir.join(output))?);
    if !matches!(
        run_bounded_output(extract(&name), &mut file, MAX_INPUT_BYTES, deadline),
        Ok(Some(1..))
    ) {
        return Ok(None);
    }
    file.flush()?;
    Ok(Some(Content::Scan(output)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignores_unsafe_and_incomplete_members() {
        let listing = concat!(
            "Path = ../escape.pdf\nSize = 1\n\nPath = @list.djvu\nSize = 1\n\n",
            "Path = *.pdf\nSize = 2\n\nPath = locked.djvu\nSize = 3\nEncrypted = +\n\n",
            "Path = huge.pdf\nSize = 536870913\n\nPath = part.pdf\nSize = 7\nSplit After = +\n\n",
            "Path = link.pdf\nSize = 5\nSymbolic Link = target\n\n",
            "Path = книги/Том 1.DJV\nSize = 12\nSymbolic Link = \nHard Link = \nCopy Link = \n\n",
            "Path = книги/Том 1.fbd\nSize = 100\n",
        );
        let members = parse_listing(listing).unwrap();
        assert_eq!(members.description(), Some("книги/Том 1.fbd"));
        assert_eq!(members.scan, Some(("книги/Том 1.DJV".into(), "book.djvu")));
        assert!(parse_listing(&"Path = book.pdf\nSize = 1\n\n".repeat(MAX_ENTRIES + 1)).is_none());
    }
}
