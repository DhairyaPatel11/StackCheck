//! The web pages. Markup follows the original's Jinja templates.

use super::collector::{Collector, Symbol};
use super::{words, Mode};
use std::collections::BTreeSet;
use std::fmt::Write;

/// Behind the numbers: code and variables. The first pair is that of 0.8.0.
const BARS: [[&str; 2]; 2] = [
    ["rgba(0,0,255,0.07)", "rgba(255, 0, 0, 0.07)"],
    ["rgba(10,108,176,0.22)", "rgba(160,66,133,0.22)"],
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortBy {
    Name,
    Code,
    Stack,
    /// Together with everything it calls.
    Total,
    Variables,
}

/// The `?sort=` parameter, such as `code_desc`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sort {
    pub by: SortBy,
    pub descending: bool,
    /// Given in the address, and therefore kept in links.
    pub explicit: bool,
}

impl Sort {
    pub const DEFAULT: Sort = Sort {
        by: SortBy::Name,
        descending: false,
        explicit: false,
    };

    pub fn parse(text: &str) -> Option<Self> {
        let (by, order) = text.split_once('_')?;
        let by = match by {
            "name" => SortBy::Name,
            "code" => SortBy::Code,
            "stack" => SortBy::Stack,
            "total" => SortBy::Total,
            "vars" => SortBy::Variables,
            _ => return None,
        };
        let descending = match order {
            "asc" => false,
            "desc" => true,
            _ => return None,
        };
        Some(Self {
            by,
            descending,
            explicit: true,
        })
    }

    fn id(self) -> &'static str {
        match self.by {
            SortBy::Name => "name",
            SortBy::Code => "code",
            SortBy::Stack => "stack",
            SortBy::Total => "total",
            SortBy::Variables => "vars",
        }
    }

    fn query(self) -> String {
        let order = if self.descending { "desc" } else { "asc" };
        if self.explicit {
            format!("?sort={}_{order}", self.id())
        } else {
            String::new()
        }
    }
}

pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&#34;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// Percent-encodes everything that could end or alter a path.
fn encode(path: &str) -> String {
    let mut out = String::new();
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"/-_.~".contains(&byte) {
            out.push(byte as char);
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// Thousands separators; zero is left blank.
pub(super) fn bytes(value: u64) -> String {
    let mut out = String::new();
    let mut value = value;
    while value >= 1000 {
        out = format!("<span class=\"secondary\">,</span>{:03}{out}", value % 1000);
        value /= 1000;
    }
    format!("{value}{out}")
}

fn total(value: u64) -> String {
    if value == 0 {
        String::new()
    } else {
        bytes(value)
    }
}

fn bar(value: u64, of: u64, color: &str) -> String {
    if value == 0 || of == 0 {
        return String::new();
    }
    let percent = 100 * u128::from(value.min(of)) / u128::from(of);
    format!("background:linear-gradient(90deg, {color} {percent}%, transparent {percent}%);")
}

fn plural(count: usize) -> &'static str {
    if count == 1 {
        ""
    } else {
        "s"
    }
}

/// Code, stack and variable bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Sizes {
    code: u64,
    stack: u64,
    total: u64,
    variables: u64,
}

impl std::iter::Sum for Sizes {
    fn sum<I: Iterator<Item = Self>>(items: I) -> Self {
        items.fold(Self::default(), |a, b| Self {
            code: a.code.saturating_add(b.code),
            stack: a.stack.saturating_add(b.stack),
            total: a.total.max(b.total),
            variables: a.variables.saturating_add(b.variables),
        })
    }
}

pub struct Pages<'a> {
    pub collector: &'a Collector,
    pub sort: Sort,
    /// For a file, where nothing can be typed and sent.
    pub saved: bool,
}

impl Pages<'_> {
    fn bars(&self) -> [&'static str; 2] {
        BARS[usize::from(self.collector.mode == Mode::Fixed)]
    }

    fn symbol(&self, id: usize) -> &Symbol {
        &self.collector.symbols[id]
    }

    fn sizes(&self, id: usize) -> Sizes {
        let symbol = self.symbol(id);
        let size = symbol.size.unwrap_or(0);
        if symbol.is_function() {
            Sizes {
                code: size,
                stack: symbol.stack_size.unwrap_or(0),
                total: symbol.deepest_callee.0,
                variables: 0,
            }
        } else {
            Sizes {
                variables: size,
                ..Sizes::default()
            }
        }
    }

    fn sum(&self, ids: &[usize]) -> Sizes {
        ids.iter().map(|id| self.sizes(*id)).sum()
    }

    fn element_sizes(&self, id: usize) -> Sizes {
        let element = &self.collector.elements[id];
        let symbols = element.functions.iter().chain(&element.variables);
        let inner = element.folders.iter().chain(&element.files);
        [
            symbols.map(|id| self.sizes(*id)).sum(),
            inner.map(|id| self.element_sizes(*id)).sum::<Sizes>(),
        ]
        .into_iter()
        .sum()
    }

    /// Sorts like Python: equal items keep their order in both directions.
    fn sorted(
        &self,
        ids: &[usize],
        name: impl Fn(usize) -> String,
        sizes: impl Fn(usize) -> Sizes,
    ) -> Vec<usize> {
        let mut keyed: Vec<((u64, String), usize)> = ids
            .iter()
            .map(|id| {
                let size = sizes(*id);
                let key = match self.sort.by {
                    SortBy::Name => (0, name(*id).to_lowercase()),
                    SortBy::Code => (size.code, String::new()),
                    SortBy::Stack => (size.stack, String::new()),
                    SortBy::Total => (size.total, String::new()),
                    SortBy::Variables => (size.variables, String::new()),
                };
                (key, *id)
            })
            .collect();
        keyed.sort_by(|(a, _), (b, _)| {
            if self.sort.descending {
                b.cmp(a)
            } else {
                a.cmp(b)
            }
        });
        keyed.into_iter().map(|(_, id)| id).collect()
    }

    fn sorted_symbols(&self, ids: &[usize]) -> Vec<usize> {
        self.sorted(
            ids,
            |id| self.symbol(id).display_name.clone(),
            |id| self.sizes(id),
        )
    }

    fn url(&self, path: &str) -> String {
        format!("/path/{}/{}", encode(path), self.sort.query())
    }

    pub(super) fn symbol_url(&self, id: usize) -> String {
        let symbol = self.symbol(id);
        if symbol.is_function() {
            self.url(&symbol.qualified_name())
        } else {
            self.url(&symbol.path)
        }
    }

    fn heading(&self, title: &str, alphabetic: bool, by: SortBy) -> String {
        let mut next = Sort {
            by,
            descending: !alphabetic,
            explicit: true,
        };
        let mut class = String::from("sortable");
        if self.sort.by == by {
            next.descending = !self.sort.descending;
            class += if self.sort.descending {
                " sort_desc"
            } else {
                " sort_asc"
            };
            class += if alphabetic { "_alpha" } else { "" };
        }
        format!("<a href=\"{}\" class=\"{class}\">{title}</a>", next.query())
    }

    pub(super) fn page(&self, title: &str, content: &str) -> String {
        if self.collector.mode == Mode::Fixed {
            return self.shell(title, content);
        }
        format!(
            r#"<!doctype html>
<html lang="en">
<head>
    <meta charset="UTF-8">
    <link rel="stylesheet" href="/static/css/bootstrap.min.css" />
    <link rel="stylesheet" href="/static/css/style.css" />
    <title>{} - StackCheck</title>
</head>
<body>
    <div class="container" id="content">
        <div class="page-header">
            <nav class="navbar navbar-default" role="navigation">
              <div class="container-fluid">
                <div class="navbar-header">
                  <a class="navbar-brand" href="/">StackCheck</a>
                </div>
              </div>
            </nav>
        </div>
        <div id="inner_content">
{content}
        </div>
    <div id="page-footer">
        <hr>
            stackcheck-pages
            <span class="secondary">– contains third-party work under the MIT license, see THIRD-PARTY.md</span>
    </div>
    </div>
</body>
</html>
"#,
            escape(title)
        )
    }

    /// The page around the content, unlike in 0.8.0.
    fn shell(&self, title: &str, content: &str) -> String {
        let mut links = String::new();
        let problems = self.collector.checked.as_ref();
        let problems = problems.map_or(0, |c| c.issues().len() + c.failed.len());
        for (group, places) in words::MENU {
            if self.saved && group == "Tools" {
                continue;
            }
            let _ = writeln!(links, "<b>{group}</b>");
            for place in places {
                let current = match place.title == title {
                    true => " aria-current=\"page\"",
                    false => "",
                };
                let count = match place.title {
                    "Problems" if problems > 0 => {
                        format!(" <span class=\"count\">{problems}</span>")
                    }
                    _ => String::new(),
                };
                let _ = writeln!(
                    links,
                    "<a href=\"{}\"{current}>{}{count}</a>",
                    place.address, place.name
                );
            }
        }
        // A function can have the name of a page.
        let known = words::of_page(title).filter(|_| !content.starts_with("<ol"));
        let name = known.map_or(title, |place| place.name);
        let head = known.filter(|place| !place.lead.is_empty());
        let head = head.map_or(String::new(), |place| {
            format!(
                "<h1>{}</h1>\n<p class=\"lead\">{}</p>\n",
                place.name, place.lead
            )
        });
        let search = match self.saved {
            // The browser can search in there.
            true => "<a class=\"all\" href=\"/all/\">All names</a>",
            false => "<form action=\"/search/\" method=\"GET\"><input type=\"search\" name=\"q\" aria-label=\"Name, file or address\" placeholder=\"Name, file or address\"></form>",
        };
        let firmware = self.collector.identity.first();
        let firmware = firmware.map_or(String::new(), |name| format!(" - {}", escape(name)));
        format!(
            r#"<!doctype html>
<html lang="en">
<head>
<meta charset="UTF-8">
<meta name="viewport" content="width=device-width">
<link rel="stylesheet" href="/static/css/stackcheck.css">
<title>{}{firmware}</title>
</head>
<body>
<header class="top">
<a class="name" href="/">StackCheck</a>
{search}
<details class="menu"><summary>Menu: {}</summary><nav>
{links}</nav></details>
</header>
<div class="frame">
<nav class="side">
{links}</nav>
<main>
{head}{content}
</main>
</div>
<footer>Made with StackCheck. Contains third-party work under the MIT license, see its THIRD-PARTY.md.</footer>
</body>
</html>
"#,
            escape(title),
            escape(name)
        )
    }

    fn breadcrumbs(&self, element: usize, line: Option<u32>) -> String {
        let mut chain = vec![element];
        while let Some(parent) = self.collector.elements[chain[chain.len() - 1]].parent {
            chain.push(parent);
        }
        let mut out = String::from("<ol class=\"breadcrumb folders\">\n");
        for id in chain.into_iter().rev() {
            let item = &self.collector.elements[id];
            let name = escape(item.name());
            let link = format!("<a href=\"{}\">{name}</a>", self.url(&item.path));
            let _ = match (id == element, line) {
                (false, _) => writeln!(out, "<li>{link}</li>"),
                (true, Some(line)) => writeln!(out, "<li class=\"active\">{link}:{line}</li>"),
                (true, None) => writeln!(out, "<li class=\"active\">{name}</li>"),
            };
        }
        out + "</ol>\n"
    }

    fn words_for_static(&self) -> &'static str {
        match self.collector.mode {
            Mode::Compat { .. } => "Static",
            Mode::Fixed => "Variables",
        }
    }

    fn directory(&self, folders: &[usize], files: &[usize]) -> String {
        let mut out = format!(
            "<table class=\"table table-bordered table-hover table-condensed\">\n<thead><tr>\
             <th width=\"100%\">{}</th> <th>Remarks</th> <th class=\"col_size\">{}</th> \
             <th class=\"col_size\">{}</th></tr></thead>\n<tbody>\n",
            self.heading("Name", true, SortBy::Name),
            self.heading("Code", false, SortBy::Code),
            self.heading(self.words_for_static(), false, SortBy::Variables),
        );
        let sum = |ids: &[usize]| ids.iter().map(|id| self.element_sizes(*id)).sum::<Sizes>();
        let float_label = match self.collector.mode {
            Mode::Compat { .. } => "<span class=\"label label-warning\">calls float</span>",
            Mode::Fixed => "<span class=\"tag\">calls float</span>",
        };
        let space = match self.collector.mode {
            Mode::Compat { .. } => " &nbsp;",
            Mode::Fixed => "",
        };
        for (ids, others, what, icon) in [
            (folders, files, "folders", "icon-folder"),
            (files, folders, "files", "icon-file"),
        ] {
            let group = sum(ids);
            let sorted = self.sorted(
                ids,
                |id| self.collector.elements[id].name().to_owned(),
                |id| self.element_sizes(id),
            );
            for id in sorted {
                let element = &self.collector.elements[id];
                let size = self.element_sizes(id);
                let float = if element.calls_float_function {
                    float_label
                } else {
                    ""
                };
                let _ = writeln!(
                    out,
                    "<tr><td><a href=\"{}\" class=\"{icon}\">{space}{}</a></td> <td>{float}</td> \
                     <td class=\"col_size\" style=\"{}\">{}</td> \
                     <td class=\"col_size\" style=\"{}\">{}</td></tr>",
                    self.url(&element.path),
                    escape(element.name()),
                    bar(size.code, group.code, self.bars()[0]),
                    total(size.code),
                    bar(size.variables, group.variables, self.bars()[1]),
                    total(size.variables),
                );
            }
            if ids.len() > 1 && !others.is_empty() {
                let _ = writeln!(
                    out,
                    "<tr><th>&sum; {} {what}</th> <th></th> <th class=\"col_size\">{}</th> \
                     <th class=\"col_size\">{}</th></tr>",
                    ids.len(),
                    total(group.code),
                    total(group.variables),
                );
            }
        }
        let all: Sizes = [sum(folders), sum(files)].into_iter().sum();
        let _ = writeln!(
            out,
            "</tbody>\n<tfoot><tr><th colspan=\"2\">&sum; over all ({} folder{}, {} file{})</th> \
             <th class=\"col_size\">{}</th> <th class=\"col_size\">{}</th></tr></tfoot>\n</table>",
            folders.len(),
            plural(folders.len()),
            files.len(),
            plural(files.len()),
            total(all.code),
            total(all.variables),
        );
        out
    }

    fn remarks(&self, symbol: &Symbol) -> String {
        [
            (symbol.called_from_other_file, "success", "x-module"),
            (symbol.calls_float_function, "warning", "calls float"),
            (symbol.performs_indirect_call, "danger", "indirect call"),
        ]
        .into_iter()
        .filter(|(shown, ..)| *shown)
        .map(|(_, class, text)| match self.collector.mode {
            Mode::Compat { .. } => format!("<span class=\"label label-{class}\">{text}</span> "),
            // These are facts, neither good nor bad.
            Mode::Fixed => format!("<span class=\"tag\">{text}</span> "),
        })
        .collect()
    }

    pub(super) fn symbols(&self, functions: &[usize], variables: &[usize]) -> String {
        // The original does not have the column for a function with its calls.
        let compat = matches!(self.collector.mode, Mode::Compat { .. });
        let columns = if compat { 0 } else { 1 };
        let with_calls = match compat {
            true => String::new(),
            false => format!(
                "<th class=\"col_size\">{}</th> ",
                self.heading("With calls", false, SortBy::Total)
            ),
        };
        let uncertain = match compat {
            true => BTreeSet::new(),
            false => self.collector.uncertain(),
        };
        let below = |id: usize| match (compat, self.symbol(id).deepest_callee.0) {
            (true, _) => String::new(),
            (_, 0) => "<td class=\"col_size\"></td> ".to_owned(),
            (_, size) if uncertain.contains(&id) => format!(
                "<td class=\"col_size\" title=\"Not everything it calls could be counted\">\
                 &ge; {}</td> ",
                bytes(size)
            ),
            (_, size) => format!("<td class=\"col_size\">{}</td> ", bytes(size)),
        };
        let mut out = format!(
            "<table class=\"table table-bordered table-hover table-condensed\">\n<thead><tr>\
             <th width=\"100%\">{}</th> <th>Remarks</th> <th class=\"col_size\">{}</th> \
             {with_calls}<th class=\"col_size\">{}</th> <th class=\"col_size\">{}</th></tr></thead>\n<tbody>\n",
            self.heading("Name", true, SortBy::Name),
            self.heading("Stack", true, SortBy::Stack),
            self.heading("Code", true, SortBy::Code),
            self.heading(self.words_for_static(), false, SortBy::Variables),
        );
        let code = self.sum(functions).code;
        let ram = self.sum(variables).variables;
        for id in self.sorted_symbols(functions) {
            let symbol = self.symbol(id);
            let _ = writeln!(
                out,
                "<tr><td><a href=\"{}\" class=\"icon-function\">{}</a></td> <td>{}</td> \
                 <td class=\"col_size\">{}</td> {}<td class=\"col_size\" style=\"{}\">{}</td> \
                 <td class=\"col_size\"></td></tr>",
                self.symbol_url(id),
                escape(&symbol.display_name),
                self.remarks(symbol),
                symbol.stack_size.map(bytes).unwrap_or_default(),
                below(id),
                bar(symbol.size.unwrap_or(0), code, self.bars()[0]),
                symbol.size.map(bytes).unwrap_or_default(),
            );
        }
        if functions.len() > 1 && !variables.is_empty() {
            let _ = writeln!(
                out,
                "<tr><th colspan=\"{}\">&sum; {} functions</th> <th class=\"col_size\">{}</th> \
                 <th></th></tr>",
                3 + columns,
                functions.len(),
                total(code)
            );
        }
        for id in self.sorted_symbols(variables) {
            let size = self.sizes(id).variables;
            let _ = writeln!(
                out,
                "<tr><td colspan=\"{}\"><span class=\"icon-variable\">{}</span></td> \
                 <td class=\"col_size\" style=\"{}\">{}</td></tr>",
                4 + columns,
                escape(&self.symbol(id).display_name),
                bar(size, ram, self.bars()[1]),
                total(size),
            );
        }
        if variables.len() > 1 && !functions.is_empty() {
            let _ = writeln!(
                out,
                "<tr><th colspan=\"{}\">&sum; {} variables</th> <th class=\"col_size\">{}</th></tr>",
                4 + columns,
                variables.len(),
                total(ram)
            );
        }
        let all_code = match self.collector.mode {
            Mode::Compat { .. } if functions.is_empty() => "None".to_owned(),
            _ => total(code),
        };
        let _ = writeln!(
            out,
            "</tbody>\n<tfoot><tr><th colspan=\"{}\">&sum; over all ({} function{}, {} variable{})\
             </th> <th class=\"col_size\">{}</th> <th class=\"col_size\">{}</th></tr></tfoot>\n\
             </table>",
            3 + columns,
            functions.len(),
            plural(functions.len()),
            variables.len(),
            plural(variables.len()),
            all_code,
            total(ram),
        );
        out
    }

    /// Code bytes with repeated functions counted once.
    fn unique_code(&self, ids: &[usize]) -> u64 {
        let mut ids = ids.to_vec();
        ids.sort_unstable();
        ids.dedup();
        self.sum(&ids).code
    }

    fn function_stats(&self, functions: &[usize], base: u64) -> String {
        let mut out = format!(
            "<table class=\"table table-bordered table-hover table-condensed\">\n<thead>\
             <tr><th rowspan=\"2\">#</th> \
             <th colspan=\"2\" style=\"text-align: center\">Stack</th> \
             <th colspan=\"2\" style=\"text-align: center\">Code</th> \
             <th rowspan=\"2\" width=\"100%\">Name</th></tr>\n\
             <tr><th class=\"col_size\">&sum; = {}</th> <th class=\"col_size\"></th> \
             <th class=\"col_size\">&sum;= {}</th> <th class=\"col_size\"></th></tr>\
             </thead>\n<tbody>\n",
            total(self.sum(functions).stack.saturating_add(base)),
            total(self.unique_code(functions)),
        );
        for (index, id) in functions.iter().enumerate() {
            let symbol = self.symbol(*id);
            let last = index + 1 == functions.len();
            let own = symbol.stack_size.unwrap_or(0);
            let running = if own > 0 && (base > 0 || !last) {
                bytes(self.sum(&functions[index..]).stack.saturating_add(base))
            } else {
                String::new()
            };
            let frame = match (own, symbol.stack_qualifiers.as_str()) {
                (0, _) => String::new(),
                (own, "static") => bytes(own),
                (own, other) => format!("{} ({})", bytes(own), escape(other)),
            };
            let (here, after) = (
                self.unique_code(&functions[index..]),
                self.unique_code(&functions[index + 1..]),
            );
            let code = if !last && here != after {
                total(here)
            } else {
                String::new()
            };
            let _ = writeln!(
                out,
                "<tr><th>{}</th> <td class=\"col_size\">{running}</td> \
                 <td class=\"col_size\">{frame}</td> <td class=\"col_size\">{code}</td> \
                 <td class=\"col_size\">{}</td> \
                 <td><a href=\"{}\" class=\"icon-function\">{}</a></td></tr>",
                index + 1,
                total(self.sizes(*id).code),
                self.symbol_url(*id),
                escape(&symbol.display_name),
            );
        }
        out += "</tbody>\n";
        if base > 0 {
            let _ = writeln!(
                out,
                "<tfoot><tr><th></th> <th class=\"col_size\">{}</th> <th></th> <th></th> \
                 <th></th> <th></th></tr></tfoot>",
                bytes(base)
            );
        }
        out + "</table>\n"
    }

    pub fn overview(&self) -> String {
        match self.collector.mode {
            Mode::Fixed => self.summary(),
            Mode::Compat { .. } => self.page("Overview", &self.code()),
        }
    }

    /// Folders, files, and links to everything else about the code.
    pub(super) fn code(&self) -> String {
        let elements = &self.collector.elements;
        let folders = self.collector.root_folders();
        // 0.8.0 forgets files that are not in any folder.
        let files: Vec<usize> = (0..elements.len())
            .filter(|_| self.collector.mode == Mode::Fixed)
            .filter(|id| elements[*id].is_file && elements[*id].parent.is_none())
            .collect();
        format!(
            "<h2>Folders</h2>\n{}\n\
             <a class=\"btn btn-default\" href=\"/all/\">Show all symbols</a>\n{}",
            self.directory(&folders, &files),
            match self.saved {
                true => "",
                false => "<a class=\"btn btn-default\" href=\"/rack/\">Analyze text snippet</a>\n",
            }
        )
    }

    pub fn all(&self) -> String {
        let table = self.symbols(&self.collector.functions(), &self.collector.variables());
        self.page("All Symbols", &table)
    }

    pub fn element(&self, id: usize) -> String {
        let element = &self.collector.elements[id];
        let crumbs = self.breadcrumbs(id, None);
        let table = if element.is_file {
            self.symbols(&element.functions, &element.variables)
        } else {
            self.directory(&element.folders, &element.files)
        };
        self.page(element.name(), &format!("{crumbs}{table}"))
    }

    fn sized_link(&self, id: usize) -> String {
        let symbol = self.symbol(id);
        let size = symbol
            .size
            .filter(|s| *s > 0)
            .map_or(String::new(), |s| format!("({s})"));
        format!(
            "<a href=\"{}\">{} {size}</a>",
            self.symbol_url(id),
            escape(&symbol.display_name)
        )
    }

    pub fn function(&self, id: usize) -> String {
        let symbol = self.symbol(id);
        let links = |ids: &[usize]| {
            let links: Vec<String> = ids.iter().map(|id| self.sized_link(*id)).collect();
            links.join(" , ")
        };
        let stack = symbol.stack_size.map_or(String::new(), |size| {
            format!("{} ({})", bytes(size), escape(&symbol.stack_qualifiers))
        });
        let callers = match symbol.callers.len() {
            0 => "No Callers".to_owned(),
            count => format!("Callers ({count})"),
        };
        let callees = match (symbol.callees.len(), self.sum(&symbol.callees).code) {
            (0, _) => "No Callees".to_owned(),
            (count, 0) => format!("Callees ({count})"),
            (count, sum) => format!(
                "Callees ({count}, <span title=\"sum of used bytes by all callees\">\
                 &Sigma;={sum} </span>)"
            ),
        };
        let mut out = self.breadcrumbs(symbol.file, symbol.line);
        if self.collector.mode == Mode::Fixed {
            let callers = match symbol.callers.len() {
                0 => "Called by nothing that was found".to_owned(),
                _ => "Called by".to_owned(),
            };
            let callees = match symbol.callees.len() {
                0 => "Calls nothing".to_owned(),
                _ => "Calls".to_owned(),
            };
            out += &self.facts(
                id,
                &callers,
                &links(&symbol.callers),
                &callees,
                &links(&symbol.callees),
            );
        } else {
            let _ = writeln!(
                out,
                "<table class=\"table table-condensed\">\n<tbody>\n\
                 <tr><th>Function</th> <td colspan=\"5\"><span class=\"icon-function\">{}</span></td></tr>\n\
                 <tr><th rowspan=\"2\"></th> <th>Address</th> <th>Remarks</th> <th>Stack</th> \
                 <th>Code</th> <th>Static</th></tr>\n\
                 <tr><td>0x{}</td> <td>{}</td> <td>{stack}</td> <td>{}</td> <td></td></tr>\n\
                 <tr><th>{callers}</th> <td colspan=\"5\">{}</td></tr>\n\
                 <tr><th>{callees}</th> <td colspan=\"5\">{}</td></tr>\n\
                 </tbody>\n</table>",
                escape(&symbol.display_name),
                escape(&symbol.digits),
                self.remarks(symbol),
                symbol.size.map(bytes).unwrap_or_default(),
                links(&symbol.callers),
                links(&symbol.callees),
            );
        }
        // What a reader looks for first comes first.
        let worst = self.worst_case(id);
        let fixed = self.collector.mode == Mode::Fixed;
        if fixed {
            out += &self.call_tree(id);
            out += &worst;
            out += &self.why_part(id);
            out += "<h2>Instructions</h2>\n";
        }
        if let Some(previous) = symbol.previous {
            let _ = writeln!(out, "<pre>{}</pre>", self.sized_link(previous));
        }
        if symbol.asm.is_empty() && self.collector.mode == Mode::Fixed {
            out +=
                "<p>To see the instructions, start with <code>--gcc-tools-base</code>, or with arm-none-eabi-objdump on the PATH.</p>\n";
        } else {
            out += "<pre>\n";
            for line in &symbol.asm {
                out += &self.assembly(line);
                out.push('\n');
            }
            out += "</pre>\n";
        }
        if let Some(next) = symbol.next {
            let _ = writeln!(out, "<pre>{}</pre>", self.sized_link(next));
        }
        if !fixed {
            out += &worst;
        }
        self.page(&symbol.display_name, &out)
    }

    /// The first part of the page about a function, unlike in 0.8.0.
    fn facts(&self, id: usize, callers: &str, from: &str, callees: &str, to: &str) -> String {
        let symbol = self.symbol(id);
        let least = match self.collector.uncertain().contains(&id) {
            true => "&ge; ",
            false => "",
        };
        let stack = match symbol.stack_size {
            None => "unknown".to_owned(),
            Some(own) => format!(
                "{} B <span class=\"secondary\">({})</span>",
                bytes(own),
                escape(&symbol.stack_qualifiers)
            ),
        };
        let list = |title: &str, links: &str| match links {
            "" => format!("<dt>{title}</dt><dd></dd>\n"),
            links => format!("<dt>{title}</dt><dd>{links}</dd>\n"),
        };
        format!(
            "<h1>{}</h1>\n<p>{}</p>\n<table>\n<thead><tr><th>Address</th> <th class=\"n\">Code</th> \
             <th class=\"n\">Own stack</th> <th class=\"n\">Stack with calls</th> <th width=\"40%\"></th></tr></thead>\n\
             <tbody><tr><td><code>0x{}</code></td> <td class=\"n\">{} B</td> <td class=\"n\">{stack}</td> \
             <td class=\"n\">{least}{} B</td> <td></td></tr></tbody>\n</table>\n<dl class=\"facts\">{}{}</dl>\n",
            escape(&symbol.display_name),
            self.remarks(symbol),
            escape(&symbol.digits),
            bytes(symbol.size.unwrap_or(0)),
            bytes(symbol.deepest_callee.0),
            list(callers, from),
            list(callees, to),
        )
    }

    fn worst_case(&self, id: usize) -> String {
        let above = self.collector.caller_path(id);
        let mut below = self.collector.callee_path(id).split_off(1);
        below.reverse();
        let mut out = String::new();
        if above.len() > 1 || !below.is_empty() {
            out += match self.collector.mode {
                Mode::Compat { .. } => "<h1>Stack Worst-Case Scenarios</h1>\n",
                Mode::Fixed => "<h2>The deepest calls, step by step</h2>\n",
            };
        }
        if self.collector.mode == Mode::Fixed {
            out += &self.gaps(id);
        }
        if above.len() <= 1 && below.is_empty() {
            return out;
        }
        out += &if below.is_empty() {
            "<p>No callees for this function.</p>\n".to_owned()
        } else {
            self.function_stats(&below, self.sum(&above).stack)
        };
        out += &if above.len() > 1 {
            self.function_stats(&above, 0)
        } else {
            "<p>No callers for this function.</p>\n".to_owned()
        };
        out
    }

    /// Not in 0.8.0: says what the numbers leave out.
    fn gaps(&self, id: usize) -> String {
        let gaps = self.collector.gaps(id);
        let mut out = String::new();
        let low = "warning\">The real stack use can be higher. ";
        let high = "info\">";
        for (ids, kind, text) in [
            (
                &gaps.unknown_stack,
                low,
                "Stack size unknown and counted as 0",
            ),
            (
                &gaps.indirect_calls,
                low,
                "Calls through function pointers are not counted",
            ),
            (&gaps.dynamic_stack, low, "Stack frame without a fixed size"),
            (&gaps.recursion, low, "Recursion, counted only once"),
            (
                &gaps.estimated,
                high,
                "No size from the compiler; upper limit worked out from the machine code",
            ),
            (
                &gaps.corrected,
                high,
                "The compiler's size leaves out saved arguments; they are added here",
            ),
        ] {
            if !ids.is_empty() {
                let links: Vec<String> = ids
                    .iter()
                    .map(|id| {
                        let name = escape(&self.symbol(*id).display_name);
                        format!("<a href=\"{}\">{name}</a>", self.symbol_url(*id))
                    })
                    .collect();
                let _ = writeln!(
                    out,
                    "<div class=\"alert alert-{kind}{text}: {}</div>",
                    links.join(", ")
                );
            }
        }
        out
    }

    /// One line of disassembly with function names turned into links.
    fn assembly(&self, line: &str) -> String {
        // `_ZN6Stream9readBytesEPcj():` labels. A carriage return stops 0.8.0
        // from finding them on Windows.
        let label = match self.collector.mode {
            Mode::Compat { windows: true } => None,
            _ => line.strip_suffix("():").filter(|n| n.starts_with('_')),
        };
        if let Some(name) = label {
            if let Some(id) = self.collector.named(name) {
                let name = &self.symbol(id).display_name;
                let call = if name.ends_with(')') { ":" } else { "():" };
                return escape(name) + call;
            }
        }
        let mut out = String::new();
        let mut rest = line;
        while let Some(at) = rest.find('<') {
            let (before, tail) = rest.split_at(at);
            out += &escape(before);
            out += "&lt;";
            rest = &tail[1..];
            let end = match self.collector.mode {
                Mode::Fixed => rest.find(['+', '>']),
                Mode::Compat { .. } => rest.find(|c: char| !c.is_alphanumeric() && c != '_'),
            };
            let name = &rest[..end.unwrap_or(rest.len())];
            let target = match self.collector.mode {
                Mode::Fixed => self.linked(before, &rest[name.len()..]),
                Mode::Compat { .. } => self.collector.named(name),
            };
            if let Some(id) = target {
                let _ = write!(
                    out,
                    "<a href=\"{}\">{}</a>",
                    self.symbol_url(id),
                    escape(&self.symbol(id).display_name)
                );
                rest = &rest[name.len()..];
            }
        }
        out + &escape(rest)
    }

    /// Finds `<name+0x8>` by the address in front of it, because the name may
    /// belong to several functions.
    fn linked(&self, before: &str, after: &str) -> Option<usize> {
        let digits = before
            .trim_end()
            .rsplit(|c: char| !c.is_ascii_hexdigit())
            .next()?;
        let offset = match after.strip_prefix("+0x") {
            Some(rest) => u64::from_str_radix(rest.split('>').next()?, 16).ok()?,
            None => 0,
        };
        let address = u64::from_str_radix(digits, 16).ok()?;
        self.collector.at_address(address.checked_sub(offset)?)
    }

    /// Lists the functions mentioned in pasted text, such as a backtrace.
    pub fn rack(&self, snippet: &str) -> String {
        let mut functions = Vec::new();
        let mut linked = String::new();
        let mut rest = snippet;
        while !rest.is_empty() {
            let is_word = |c: char| c.is_alphanumeric() || c == '_';
            let (word, after) = rest.split_at(rest.find(|c| !is_word(c)).unwrap_or(rest.len()));
            match self.collector.named(word) {
                Some(id) => {
                    if self.symbol(id).is_function() {
                        functions.push(id);
                    }
                    let name = escape(&self.symbol(id).name);
                    let _ = write!(linked, "<a href=\"{}\">{name}</a>", self.symbol_url(id));
                }
                None => linked += &escape(word),
            }
            let (other, after) = after.split_at(after.find(is_word).unwrap_or(after.len()));
            linked += &escape(other);
            rest = after;
        }
        let mut out = String::new();
        if !snippet.is_empty() {
            let _ = writeln!(out, "<h1>Snippet</h1>\n<pre>{linked}</pre>");
        }
        out += "<h1>Functions</h1>\n";
        out += &if functions.is_empty() {
            "<p>No functions found.</p>\n".to_owned()
        } else {
            self.function_stats(&functions, 0)
        };
        let _ = writeln!(
            out,
            "<h1>Paste Your Snippet</h1>\n<form action=\".\" method=\"POST\">\n\
             <textarea class=\"form-control\" name=\"snippet\" placeholder=\"paste some text \
             with identifiers from your code\" rows=\"10\">{}</textarea>\n\
             <input class=\"btn btn-default\" type=\"submit\" name=\"submit\" value=\"submit\">\n\
             </form>",
            escape(snippet)
        );
        self.page("rack", &out)
    }
}
