//! The web pages as files, to send to someone or to keep with a build. They
//! open without a server.

use super::collector::Collector;
use super::html::escape;
use super::server;
use crate::digest::sha256;
use crate::{err, Error, Result};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::path::Path;

/// More than any firmware needs, so that a mistake cannot fill the disk.
const MOST: usize = 200_000;
/// A file has no server that sends these rules.
const RULES: &str = "<meta http-equiv=\"Content-Security-Policy\" content=\"script-src 'none'; \
    object-src 'none'; frame-src 'none'; connect-src 'none'; form-action 'none'; base-uri 'none'\">";

#[derive(Default)]
struct Files {
    /// Address on the server, and the file that it becomes.
    names: BTreeMap<String, String>,
    /// In lower case, as some systems do not tell them apart.
    taken: HashSet<String>,
    queue: VecDeque<String>,
}

impl Files {
    /// The file for an address. It is the same for every build, so that a link
    /// to a page stays right.
    fn name(&mut self, address: &str) -> String {
        if let Some(name) = self.names.get(address) {
            return name.clone();
        }
        let (path, query) = address.split_once('?').unwrap_or((address, ""));
        let single = path.trim_matches('/');
        let name = if address == "/" {
            "index.html".to_owned()
        } else if single.starts_with("static/") {
            single.to_owned()
        } else if query.is_empty() && !single.contains('/') {
            format!("pages/{single}.html")
        } else {
            let last = server::decode(single, false);
            let last = last.rsplit('/').next().unwrap_or_default();
            let words = format!("{last}-{}", query.rsplit('=').next().unwrap_or_default());
            let kept = words
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || "_-".contains(*c));
            let kept: String = kept.take(40).collect();
            let code = sha256(address.as_bytes());
            // Two of the same are next to impossible, but would lose a page.
            let mut names = (10..=code.len())
                .map(|length| format!("pages/{}-{}.html", kept.trim_matches('-'), &code[..length]));
            let free = names.find(|name| !self.taken.contains(&name.to_lowercase()));
            free.unwrap_or_else(|| format!("pages/{code}.html"))
        };
        self.taken.insert(name.to_lowercase());
        self.names.insert(address.to_owned(), name.clone());
        self.queue.push_back(address.to_owned());
        name
    }

    /// Where a link on the page `from` leads, as a relative path. `None` if it
    /// cannot work without a server.
    fn link(&mut self, collector: &Collector, from: &str, link: &str) -> Option<String> {
        if link.starts_with("https://") || link.starts_with('#') {
            return Some(link.to_owned());
        }
        let page = from.split('?').next().unwrap_or(from);
        let mut address = match link.strip_prefix('?') {
            Some(_) => format!("{page}{link}"),
            None => link.to_owned(),
        };
        if address.starts_with("/symbol/") {
            address = server::saved(collector, &address).location?;
        }
        // Each table in every order would be ten times as many files.
        let (path, query) = address.split_once('?').unwrap_or((&address, ""));
        if query.starts_with("sort=") && !matches!(path, "/all/" | "/code/") {
            if link.starts_with('?') {
                return None;
            }
            address = path.to_owned();
        }
        if !self.names.contains_key(&address) && !server::exists(collector, &address) {
            return None;
        }
        let name = self.name(&address);
        // All pages except the first are one folder down.
        Some(match (from, name.strip_prefix("pages/")) {
            ("/", _) => name,
            (_, Some(name)) => name.to_owned(),
            _ => format!("../{name}"),
        })
    }

    /// Makes every link on a page relative.
    fn rewrite(&mut self, collector: &Collector, from: &str, page: &str) -> String {
        const START: &str = " href=\"";
        let mut out = String::with_capacity(page.len());
        let mut rest = page;
        // Text from the firmware has no quotes, so this is always an attribute.
        while let Some(at) = rest.find(START) {
            let (before, after) = rest.split_at(at);
            out += before;
            let after = &after[START.len()..];
            let Some((link, more)) = after.split_once('"') else {
                rest = after;
                break;
            };
            if let Some(link) = self.link(collector, from, &link.replace("&amp;", "&")) {
                out += &format!("{START}{}\"", escape(&link));
            }
            rest = more;
        }
        out += rest;
        out.replacen(
            "<meta charset=\"UTF-8\">",
            &format!("<meta charset=\"UTF-8\">\n{RULES}"),
            1,
        )
    }
}

/// Writes `~` for a home folder such as `C:/Users/name`. The pages are for
/// other people, and debug information has full paths.
fn without_home(page: &str) -> String {
    let mut out = String::with_capacity(page.len());
    let mut rest = page;
    let starts = ["/Users/", "/home/", "\\Users\\"];
    while let Some((at, start)) = starts
        .iter()
        .filter_map(|s| rest.find(s).map(|at| (at, s)))
        .min()
    {
        let (before, after) = (&rest[..at], &rest[at + start.len()..]);
        let end = after
            .find(['/', '\\', '"', '<', '&', '\n'])
            .filter(|end| *end > 0 && after[*end..].starts_with(['/', '\\']));
        // `C:` and the `/c` of Git Bash belong to it. `src/home/` is another folder.
        let mut kept = before;
        let mut last = before.chars().rev();
        if let (Some(second), Some(first)) = (last.next(), last.next()) {
            let drive = second == ':' && first.is_ascii_alphabetic();
            let mounted = first == '/' && second.is_ascii_alphabetic();
            if drive || mounted {
                kept = &before[..before.len() - 2];
            }
        }
        let inside = |c: char| c.is_alphanumeric() || "_-./\\".contains(c);
        match end.filter(|_| !kept.ends_with(inside)) {
            Some(end) => {
                out += kept;
                out.push('~');
                rest = &after[end..];
            }
            None => {
                out += &rest[..at + start.len()];
                rest = after;
            }
        }
    }
    out + rest
}

/// Gives every page to `write`, with its file name. Returns how many there are.
pub fn pages(
    collector: &Collector,
    write: &mut dyn FnMut(&str, &[u8]) -> Result<()>,
) -> Result<usize> {
    let mut files = Files::default();
    files.name("/");
    let mut count = 0;
    while let Some(address) = files.queue.pop_front() {
        if files.names.len() > MOST {
            return err(format!("the pages would be more than {MOST} files"));
        }
        let found = server::saved(collector, &address);
        let name = files.name(&address);
        if found.kind.starts_with("text/html") {
            let page = String::from_utf8_lossy(&found.body);
            let page = files.rewrite(collector, &address, &page);
            write(&name, without_home(&page).as_bytes())?;
            count += 1;
        } else {
            write(&name, &found.body)?;
        }
    }
    Ok(count)
}

/// Writes the pages to a folder that is new or empty, so nothing gets lost.
pub fn to_folder(collector: &Collector, folder: &str) -> Result<usize> {
    let place = Path::new(folder);
    let failed = |e: std::io::Error| Error(format!("cannot write to {folder}: {e}"));
    std::fs::create_dir_all(place).map_err(failed)?;
    if std::fs::read_dir(place).map_err(failed)?.next().is_some() {
        return err(format!(
            "{folder} is not empty; name a new folder, or delete this one first"
        ));
    }
    for part in ["pages", "static/css"] {
        std::fs::create_dir_all(place.join(part)).map_err(failed)?;
    }
    pages(collector, &mut |name, data| {
        std::fs::write(place.join(name), data).map_err(failed)
    })
}

/// A folder of this computer that the pages name, such as `C_Users/name`.
pub fn own_folder(collector: &Collector) -> Option<String> {
    collector.symbols.iter().find_map(|symbol| {
        let mut parts = symbol.path.split('/');
        let (first, second) = (parts.next()?, parts.next()?);
        let drive = first.as_bytes();
        let drive = drive.len() > 2 && drive[0].is_ascii_alphabetic() && drive[1] == b'_';
        let home = matches!(first, "home" | "Users");
        (home || drive && first.ends_with("_Users")).then(|| format!("{first}/{second}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_folders_are_left_out() {
        for (page, wanted) in [
            ("\"C:/Users/ann b/fw/main.c:3\"", "\"~/fw/main.c:3\""),
            ("/home/ann/a.c /home/bob/b.c", "~/a.c ~/b.c"),
            ("<td>/c/Users/ann/a.c", "<td>~/a.c"),
            ("in C:\\Users\\ann\\a.c", "in ~\\a.c"),
            ("(/Users/ann/x)", "(~/x)"),
        ] {
            assert_eq!(without_home(page), wanted);
        }
        for same in [
            "src/home/lights/a.c",
            "../home/x/a.c",
            "/home/<b>x</b>/",
            "/home/",
            "/home//a",
            "é:/home",
            "D:/work/home/ann/a.c",
        ] {
            assert_eq!(without_home(same), same);
        }
    }
}
