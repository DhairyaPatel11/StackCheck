//! What keeps a function or variable in the firmware.

use stackcheck::cli;
use stackcheck::elf::Elf;
use stackcheck::json::{parse, Value};
use stackcheck::mcu;
use stackcheck::why::Why;

fn load(example: &str) -> (Elf, Why) {
    let elf = Elf::read(&format!("examples/build/{example}/firmware.elf")).unwrap();
    let why = Why::new(&elf).unwrap();
    (elf, why)
}

fn run(args: &[&str]) -> stackcheck::Result<String> {
    let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    cli::run(&args).map(|o| {
        assert_eq!(o.code, 0);
        o.stdout
    })
}

fn path(elf: &Elf, why: &Why, name: &str) -> Vec<String> {
    let found = why.find(elf, name);
    assert_eq!(found.len(), 1, "{name}");
    let path = why.path(found[0]).into_iter();
    path.map(|(item, _)| why.items[item].name.clone()).collect()
}

/// The entry of a task is only an address that `main` gives to the kernel.
#[test]
fn an_address_counts_like_a_call() {
    let (elf, why) = load("task-stacks");
    let found = path(&elf, &why, "filter_task");
    assert_eq!(found.last().unwrap(), "filter_task");
    assert!(found.len() > 2 && found[0] == "Reset_Handler", "{found:?}");
    let reason = why.reason(&elf, why.find(&elf, "filter_task")[0]);
    let line = reason.path.last().unwrap().line.as_ref().unwrap();
    let source = std::fs::read_to_string("examples/task-stacks/main.c").unwrap();
    let text = source.lines().nth(line.line as usize - 1).unwrap();
    assert!(text.contains("xTaskCreate("), "{line}: {text}");
}

#[test]
fn what_goes_is_never_more_than_all() {
    for example in [
        "crash",
        "dma",
        "heap",
        "interrupts",
        "pointers",
        "task-stacks",
    ] {
        let (elf, why) = load(example);
        let need = mcu::need(&elf);
        let own = |n: usize| why.items.iter().map(|i| [i.flash, i.ram][n]).sum::<u64>();
        assert!(own(0) <= need.flash && own(1) <= need.ram, "{example}");
        for item in 0..why.items.len() {
            let one = &why.items[item];
            if why.is_reached(item) {
                assert!(one.with_all[0] >= one.flash && one.with_all[0] <= need.flash);
                assert!(one.with_all[1] >= one.ram && one.with_all[1] <= need.ram);
                // What is used by one other goes together with that one.
                let users = why.users(item);
                let used: Vec<_> = users.iter().filter(|u| why.is_reached(u.item)).collect();
                if let ([user], true) = (&used[..], why.path(item).len() > 1) {
                    let over = &why.items[user.item];
                    assert!(
                        over.with_all[0] >= over.flash + one.with_all[0],
                        "{}",
                        one.name
                    );
                }
            } else {
                assert_eq!((one.with_all, why.path(item).len()), ([0, 0], 0));
            }
        }
    }
}

#[test]
fn shared_things_are_not_counted_for_one_user() {
    let (elf, why) = load("heap");
    let item = |name: &str| &why.items[why.find(&elf, name)[0]];
    // Two functions use it, so it goes with neither of them, but with `main`.
    let users = why.users(why.find(&elf, "pvPortMalloc")[0]);
    assert!(users.len() > 1);
    let shared = item("pvPortMalloc");
    assert!(shared.with_all[0] >= shared.flash);
    let main = why.find(&elf, "main")[0];
    for user in users.iter().filter(|u| u.item != main) {
        let user = &why.items[user.item];
        assert!(
            user.with_all[0] < user.flash + shared.flash,
            "{}",
            user.name
        );
    }
    let main = &why.items[main];
    assert!(main.with_all[0] > main.flash + shared.flash);
}

#[test]
fn the_outputs_agree() {
    let elf = "examples/build/task-stacks/firmware.elf";
    let text = run(&["why", elf, "filter_task"]).unwrap();
    assert!(
        text.contains("start of the program") && text.contains("used at "),
        "{text}"
    );
    let json = parse(
        run(&["why", elf, "filter_task", "--json"])
            .unwrap()
            .as_bytes(),
    )
    .unwrap();
    let found = json.get("found").and_then(Value::as_array).unwrap();
    let path = found[0].get("path").and_then(Value::as_array).unwrap();
    assert_eq!(
        path.len(),
        text.lines().filter(|l| l.contains(" B  ")).count()
    );
    let markdown = run(&["why", elf, "filter_task", "--format", "markdown"]).unwrap();
    assert!(markdown.contains("### Why `"));

    let most = run(&["why", elf, "--top", "3"]).unwrap();
    assert_eq!(most.lines().filter(|l| l.contains(" B  ")).count(), 3);
    let error = run(&["why", elf, "no_such_name"]).unwrap_err().to_string();
    assert!(error.contains("no function or variable"), "{error}");
    assert!(run(&["why", elf, "--top", "0"]).is_err());
}
