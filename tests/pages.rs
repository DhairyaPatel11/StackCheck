//! The web pages that show what `stackcheck check` finds.

mod common;

use stackcheck::elf::Elf;
use stackcheck::folder::{self, Options};
use stackcheck::mcu;
use stackcheck::web::{collector::Collector, server};

fn firmware(name: &str, chip: Option<&str>) -> Collector {
    let path = format!("examples/build/{name}/firmware.elf");
    let options = Options {
        mcu: chip.map(|c| mcu::find(c).unwrap()),
        ..Options::default()
    };
    let mut checked = folder::check(&path, &options).unwrap().firmware.remove(0);
    let usage = checked.stack_usage.take();
    let mut model = Collector::from_elf(Elf::read(&path).unwrap(), usage).unwrap();
    model.mcu = options.mcu;
    model.checked = Some(checked);
    model.identity = vec!["<b>firmware.elf".into(), "today".into()];
    model
}

fn page(model: &Collector, address: &str) -> String {
    let answer = server::respond(model, "GET", address, "");
    assert_eq!(answer.status, 200, "{address}");
    let text = String::from_utf8(answer.body).unwrap();
    // Everything comes from this server, and nothing runs.
    for bad in ["<script", "src=\"http", "stylesheet\" href=\"http"] {
        assert!(!text.contains(bad), "{address}: {bad}");
    }
    let count = |tag: &str| text.matches(tag).count();
    for (start, end) in [
        ("<table", "</table>"),
        ("<div", "</div>"),
        ("<section", "</section>"),
        ("<tr", "</tr>"),
        ("<td", "</td>"),
        ("<span", "</span>"),
        ("<dl", "</dl>"),
    ] {
        assert_eq!(count(start), count(end), "{address}: {start}");
    }
    text
}

#[test]
fn the_overview_starts_with_the_result() {
    let model = firmware("interrupts", Some("STM32F411CE"));
    let text = page(&model, "/");
    let place = |what: &str| text.find(what).unwrap_or_else(|| panic!("{what}: {text}"));
    let order = [
        "&lt;b&gt;firmware.elf",
        "problems</a> found",
        "What was checked",
        "It fits</span>",
        "Fix these first",
        "How to fix it:",
        "How full is the memory?",
        "Which stacks are the tightest?",
        "What was not counted",
    ];
    assert!(order.windows(2).all(|w| place(w[0]) < place(w[1])));
    assert!(page(&model, "/memory/").contains(">.text</b>"));
    let done = page(&firmware("dma", Some("STM32F407VG")), "/");
    assert!(done.contains("DMA buffers</span>"));
}

#[test]
fn problems_can_be_filtered() {
    let model = firmware("interrupts", None);
    let findings = |address: &str| page(&model, address).matches("class=\"finding").count();
    let all = model.checked.as_ref().unwrap().issues().len();
    assert!(all > 1);
    assert_eq!(findings("/problems/"), all);
    let some = findings("/problems/?kind=PRIORITY_TOO_HIGH");
    assert!(some > 0 && some < all, "{some}");
    // Something that is not there shows everything, not nothing.
    assert_eq!(findings("/problems/?kind=%3Cscript%3E"), all);
}

#[test]
fn stacks_and_the_heap_are_shown() {
    let text = page(&firmware("heap", None), "/stacks/");
    assert!(text.contains("FreeRTOS heap <span class=\"is is-bad\" title=\"HEAP_TOO_SMALL\">FreeRTOS heap is too small"));
    assert!(text.contains("created by <a"));
    assert!(text.contains("title=\"There is 2592 B\""), "{text}");
}

#[test]
fn buffers_for_dma_are_on_the_memory_page() {
    let text = page(&firmware("dma", Some("STM32F407VG")), "/memory/");
    assert!(text.contains("DMA_UNREACHABLE"));
    assert!(!page(&firmware("heap", None), "/memory/").contains("Buffers for DMA"));
}

/// Every problem comes with its name in plain words and what to do.
#[test]
fn problems_say_what_to_do() {
    let model = firmware("interrupts", None);
    let text = page(&model, "/problems/");
    let mut codes: Vec<&str> = Vec::new();
    for (_, issue) in model.checked.as_ref().unwrap().issues() {
        if !codes.contains(&issue.status.code()) {
            codes.push(issue.status.code());
        }
    }
    let count = |what: &str| text.matches(what).count();
    assert_eq!(count("class=\"group\""), codes.len());
    assert_eq!(count("How to fix it:"), codes.len());
    assert!(codes.iter().all(|c| text.contains(&format!(">{c}</code>"))));
    assert!(text.contains("Interrupt calls a function meant for tasks"));
}

/// The menu leads to every page, and each says what it is for.
#[test]
fn every_page_says_what_it_is_for() {
    let model = firmware("heap", None);
    let start = page(&model, "/");
    let menu = start.split("<nav class=\"side\">").nth(1).unwrap();
    let menu = menu.split("</nav>").next().unwrap();
    let links: Vec<&str> = menu.split("href=\"").skip(1).collect();
    assert_eq!(links.len(), 10);
    for link in links {
        let address = link.split('"').next().unwrap();
        let text = page(&model, address);
        assert_eq!(text.matches("<h1").count(), 1, "{address}");
        assert_eq!(
            text.matches("aria-current=\"page\"").count(),
            2,
            "{address}"
        );
        assert_eq!(text.contains("class=\"lead\""), address != "/", "{address}");
    }
}

/// Never a clean result if a check could not run.
#[test]
fn what_was_not_checked_is_said() {
    let mut model = firmware("heap", None);
    let checked = model.checked.as_mut().unwrap();
    (checked.tasks, checked.interrupts, checked.heap) = (None, None, None);
    (checked.startup, checked.dma) = (None, None);
    checked.failed.clear();
    assert!(page(&model, "/").contains("<h1><span class=\"is is-good\">No problem found<"));
    let checked = model.checked.as_mut().unwrap();
    checked.failed.push("Tasks: <no> reason".into());
    let text = page(&model, "/");
    assert!(!text.contains("<h1><span class=\"is is-good\"") && text.contains("1 thing</a>"));
    assert!(page(&model, "/problems/").contains("Tasks: &lt;no&gt; reason"));
}

#[test]
fn search_finds_names_and_addresses() {
    let model = firmware("interrupts", None);
    let elf = model.memory.as_ref().unwrap();
    let main = elf.functions.iter().find(|f| f.name == "main").unwrap();
    assert!(page(&model, "/search/?q=MAIN").contains("/main/\""));
    let inside = format!("/search/?q=0x{:x}", main.address + 2);
    let text = page(&model, &inside);
    assert!(text.contains("<h2>1 result for") && text.contains("/main/\""));
    let text = page(&model, "/search/?q=%3Cscript%3E");
    assert!(text.contains("<h2>0 results for &lt;script&gt;"));
    for address in ["/search/", "/code/", "/all/", "/pointers/", "/advice/"] {
        page(&model, address);
    }
}

#[test]
fn a_function_shows_its_stack_before_its_code() {
    let model = firmware("interrupts", None);
    let id = model.named("main").unwrap();
    let address = format!("/path/{}/", model.symbols[id].qualified_name());
    let address = address.replace('<', "%3C").replace('>', "%3E");
    let text = page(&model, &address);
    assert!(text.contains("Stack with calls") && text.contains("<h2>Instructions"));
}

fn function(model: &Collector, name: &str) -> String {
    let id = model.named(name).unwrap();
    let address = format!("/path/{}/", model.symbols[id].qualified_name());
    page(model, &address.replace('<', "%3C").replace('>', "%3E"))
}

/// Text of the rows of the call tree, without tags.
fn calls(page: &str) -> Vec<String> {
    let Some((_, tree)) = page.split_once("<div class=\"tree calls\">") else {
        return Vec::new();
    };
    let end = tree.find("<h2>").unwrap();
    let rows = tree[..end].lines().filter(|l| l.contains("class=\"what\""));
    rows.map(|line| {
        let parts = line.split('<').filter_map(|p| p.split_once('>'));
        let text: String = parts.map(|(_, t)| t).collect();
        text.trim().to_owned()
    })
    .collect()
}

/// Functions with their own stack and what they call.
fn model_of(functions: &[(&str, u64, &[usize])]) -> Collector {
    let symbols: Vec<_> = functions
        .iter()
        .enumerate()
        .map(|(at, (name, _, _))| common::func(Box::leak((*name).into()), 4 * at as u32, 4))
        .collect();
    let file = common::with_processor(common::elf(&[0; 4096], &symbols), 13, b'M');
    let mut model = Collector::from_elf(Elf::parse(file).unwrap(), None).unwrap();
    let ids: Vec<usize> = functions
        .iter()
        .map(|(name, _, _)| model.named(name).unwrap())
        .collect();
    for id in &ids {
        model.symbols[*id].callees.clear();
        model.symbols[*id].callers.clear();
    }
    for (id, (_, stack, callees)) in ids.iter().zip(functions) {
        model.symbols[*id].stack_size = Some(*stack);
        model.symbols[*id].stack_qualifiers = "static".into();
        for to in *callees {
            model.symbols[*id].callees.push(ids[*to]);
            model.symbols[ids[*to]].callers.push(*id);
        }
    }
    model.build_call_trees();
    model
}

#[test]
fn the_calls_below_are_a_tree() {
    let model = model_of(&[
        ("top", 8, &[1, 2]),
        ("small", 16, &[3]),
        ("big", 100, &[3]),
        ("shared", 24, &[4]),
        ("end", 0, &[]),
    ]);
    let text = function(&model, "top");
    let rows = calls(&text);
    let expected = [
        "Function Own So far With calls",
        "top 8 8 132",
        "big 100 108 124",
        "shared 24 132 24",
        "end 0 132 0",
        "small 16 24 40",
        "shared its calls are shown above 24 48 24",
    ];
    assert_eq!(rows, expected);
    // Only the deepest calls are open.
    assert_eq!(
        text.matches("<details open><summary><span class=\"what\"")
            .count(),
        3
    );
    assert_eq!(
        text.matches("<details").count(),
        text.matches("</details>").count()
    );
    assert!(calls(&function(&model, "end")).is_empty());
}

#[test]
fn the_call_tree_ends() {
    // Recursion
    let model = model_of(&[("a", 8, &[1]), ("b", 16, &[0, 2]), ("c", 4, &[])]);
    let rows = calls(&function(&model, "a"));
    let expected = [
        "a recursion, counted once 8 8 &ge; 28",
        "b recursion, counted once 16 24 &ge; 28",
        "a recursion, counted once its calls are shown above 8 32 &ge; 28",
        "c 4 28 4",
    ];
    assert_eq!(rows[1..], expected);

    // Each function calls all later ones: far too many paths.
    let later: Vec<Vec<usize>> = (0..90).map(|n| (n + 1..90).collect()).collect();
    let names: Vec<String> = (0..90).map(|n| format!("f{n}")).collect();
    let all: Vec<(&str, u64, &[usize])> = names
        .iter()
        .zip(&later)
        .map(|(name, to)| (name.as_str(), 8, to.as_slice()))
        .collect();
    let rows = calls(&function(&model_of(&all), "f0"));
    assert!(rows.len() < 400, "{}", rows.len());
    assert!(rows[61].starts_with("f60 open it to see its calls 8 488 "));
    assert!(rows.last().unwrap().ends_with("more, not shown here"));
}

#[test]
fn a_crash_is_explained_from_pasted_text() {
    let model = firmware("crash", None);
    assert!(page(&model, "/crash/").contains("<textarea"));
    let elf = model.memory.as_ref().unwrap();
    let read = elf.functions.iter().find(|f| f.name == "read_offset");
    let body = format!(
        "registers=%3Cscript%3E+r0%3D0+pc%3D0x{:x}+cfsr%3D0x8200+bfar%3D0x8",
        read.unwrap().address
    );
    let answer = server::respond(&model, "POST", "/crash/", &body);
    let text = String::from_utf8(answer.body).unwrap();
    assert!(!text.contains("<script") && text.contains("&lt;script&gt;"));
    assert!(text.contains("<h2>In <a href=\"") && text.contains(">read_offset</a>"));
    assert!(text.contains("PRECISERR") && text.contains("null pointer"));
    let answer = server::respond(&model, "POST", "/crash/", "registers=hello");
    assert!(String::from_utf8(answer.body)
        .unwrap()
        .contains("no register values"));
    assert_eq!(server::respond(&model, "POST", "/memory/", "").status, 405);
}

#[test]
fn the_size_page_has_every_name() {
    let model = firmware("task-stacks", None);
    let text = page(&model, "/sizes/");
    assert_eq!(
        text.matches("<details").count(),
        text.matches("</details>").count()
    );
    assert!(text.contains("title=\"C:/stackcheck/main.c: "), "{text}");
    let tree = model.tree.as_ref().unwrap();
    let mut open = vec![tree];
    while let Some(node) = open.pop() {
        open.extend(&node.children);
        assert!(text.contains(&node.name), "{}", node.name);
    }
    // The boxes stay inside the picture.
    for style in text.split("<div style=\"").skip(1) {
        let of = |name: &str| -> f64 {
            let rest = style.split_once(name).unwrap().1;
            rest[..rest.find('%').unwrap()].parse().unwrap()
        };
        assert!(of("left:") + of("width:") < 100.1 && of("top:") + of("height:") < 100.1);
    }
}

#[test]
fn the_page_of_a_function_says_why_it_is_there() {
    let model = firmware("task-stacks", None);
    let text = page(&model, "/sizes/");
    assert!(text.contains("What keeps the most in the firmware"));
    let start = text.find("Own flash</th>").unwrap();
    let from = &text[start..];
    let link = from
        .split("href=\"")
        .find(|l| l.contains("filter_task"))
        .unwrap();
    let text = page(&model, link.split('"').next().unwrap());
    let part = text.split("Why it is in the firmware").nth(1).unwrap();
    assert!(
        part.contains("start of the program") && part.contains("main.c:"),
        "{part}"
    );
}

/// The pages of 0.8.0 stay as they are.
#[test]
fn compat_has_none_of_this() {
    use stackcheck::web::Mode;
    let model = Collector::new(Mode::Compat { windows: false }, false);
    for address in [
        "/problems/",
        "/stacks/",
        "/search/?q=a",
        "/code/",
        "/crash/",
        "/sizes/",
    ] {
        assert_eq!(server::respond(&model, "GET", address, "").status, 404);
    }
    let text = String::from_utf8(server::respond(&model, "GET", "/", "").body).unwrap();
    assert!(text.contains("bootstrap.min.css") && !text.contains("stackcheck.css"));
}
