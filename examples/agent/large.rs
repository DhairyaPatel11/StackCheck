//! Writes the modules of the case `large`, always the same ones.
//!
//! The modules are in layers, and each one updates some of the layer below.
//! Two of them call a function that only tasks may call, and the serial
//! interrupt reaches both through the table of commands.

use std::fmt::Write as _;
use std::path::Path;

const LAYERS: usize = 6;
const NAMES: [&str; 96] = [
    "backlight",
    "menu",
    "language",
    "clock",
    "alarm",
    "volume",
    "melody",
    "keypad",
    "profile",
    "schedule",
    "holiday",
    "scene",
    "timezone",
    "greeting",
    "display",
    "theme", // layer 1
    "heating",
    "cooling",
    "ventilation",
    "boiler",
    "radiator",
    "shutter",
    "awning",
    "window",
    "lighting",
    "dimmer",
    "garage",
    "gate",
    "irrigation",
    "pool",
    "sauna",
    "doorbell", // 2
    "setpoint",
    "hysteresis",
    "curve",
    "limiter",
    "ramp",
    "filter",
    "average",
    "trend",
    "forecast",
    "balance",
    "budget",
    "tariff",
    "demand",
    "reserve",
    "priority",
    "interlock", // 3
    "pump",
    "valve",
    "fan",
    "compressor",
    "burner",
    "relay",
    "motor",
    "damper",
    "mixer",
    "heater",
    "igniter",
    "circulator",
    "servo",
    "solenoid",
    "contactor",
    "triac", // 4
    "pressure",
    "humidity",
    "flow",
    "level",
    "leak",
    "smoke",
    "current",
    "voltage",
    "power",
    "energy",
    "frequency",
    "vibration",
    "position",
    "speed",
    "torque",
    "outdoor", // 5
    "calibration",
    "counter",
    "history",
    "journal",
    "statistics",
    "watch",
    "health",
    "service",
    "wear",
    "runtime",
    "lockout",
    "failsafe",
    "backup",
    "battery",
    "charger",
    "sleep", // 6
];
/// Modules that tell the user interface about a change, from a task.
const REPORTING: [&str; 12] = [
    "alarm", "doorbell", "window", "forecast", "burner", "leak", "smoke", "power", "service",
    "lockout", "battery", "position",
];
/// Modules that write their values to the flash, from a task.
const FLUSHING: [&str; 7] = [
    "profile",
    "schedule",
    "curve",
    "energy",
    "journal",
    "backup",
    "statistics",
];
/// Here the update itself does so: what is wrong.
const REPORTS_AT_ONCE: &str = "lockout";
const FLUSHES_AT_ONCE: &str = "energy";

/// The modules that have a command.
pub fn commands() -> Vec<&'static str> {
    let above = NAMES.iter().take(4 * NAMES.len() / LAYERS);
    above.copied().step_by(2).chain(["calibration"]).collect()
}

/// The modules that the update of this one also updates.
fn below(at: usize) -> Vec<&'static str> {
    let size = NAMES.len() / LAYERS;
    let (layer, place) = (at / size, at % size);
    if layer + 1 == LAYERS {
        return Vec::new();
    }
    let mut places = vec![(place * 5 + layer) % size];
    if place % 3 != 0 {
        places.push((place * 7 + 3) % size);
    }
    places.dedup();
    let next = &NAMES[(layer + 1) * size..];
    places.into_iter().map(|p| next[p]).collect()
}

fn module(at: usize) -> String {
    let name = NAMES[at];
    let upper = name.to_uppercase();
    let below = below(at);
    let key = at + 16;
    let (limit, step) = (100 + at * 37 % 900, 1 + at * 11 % 7);
    let reports = REPORTING.contains(&name);
    let flushes = FLUSHING.contains(&name);
    let mut out = format!("#include \"{name}.h\"\n");
    let mut includes: Vec<&str> = below.clone();
    includes.push("storage");
    if reports {
        includes.push("events");
    }
    includes.sort_unstable();
    for include in includes {
        let _ = writeln!(out, "#include \"{include}.h\"");
    }
    let _ = write!(
        out,
        "\n#define {upper}_KEY {key}\n#define {upper}_LIMIT {limit}\n\nstatic uint32_t {name}_value;\n\
         static uint32_t {name}_changes;\n"
    );
    if reports {
        let _ = write!(
            out,
            "static uint32_t {name}_reported;\n\nstatic void {name}_report(void)\n{{\n    \
             {name}_reported = {name}_changes;\n    events_post({key});\n}}\n"
        );
    }
    let shape = match at % 4 {
        0 => format!(
            "static uint32_t {name}_scaled(uint32_t value)\n{{\n    return value * {step} / 8;\n}}\n"
        ),
        1 => format!(
            "/* Follows the new value in steps, so that nothing jumps. */\nstatic uint32_t \
             {name}_scaled(uint32_t value)\n{{\n    if (value > {name}_value + {step})\n        \
             return {name}_value + {step};\n    return value;\n}}\n"
        ),
        2 => format!(
            "static uint32_t {name}_scaled(uint32_t value)\n{{\n    uint32_t sum = 0;\n    \
             for (uint32_t bit = 0; bit < 16; bit++)\n        sum += (value >> bit & 1) * \
             {step};\n    return value ^ sum;\n}}\n"
        ),
        _ => format!(
            "/* Two thirds of the old value and one of the new. */\nstatic uint32_t \
             {name}_scaled(uint32_t value)\n{{\n    return ({name}_value * 2 + value + {step}) / 3;\n}}\n"
        ),
    };
    let _ = write!(
        out,
        "\n{shape}\nuint32_t {name}_get(void)\n{{\n    return {name}_value;\n}}\n\nvoid \
         {name}_update(uint32_t value)\n{{\n    uint32_t next = {name}_scaled(value);\n    if \
         (next > {upper}_LIMIT)\n        next = {upper}_LIMIT;\n    if (next == {name}_value)\n        \
         return;\n    {name}_value = next;\n    {name}_changes++;\n    storage_put({upper}_KEY, next);\n"
    );
    for (number, other) in below.iter().enumerate() {
        let _ = match number {
            0 => writeln!(out, "    {other}_update(next + {step});"),
            _ => writeln!(
                out,
                "    if (next > {upper}_LIMIT / 2)\n        {other}_update(next / 2);"
            ),
        };
    }
    if name == REPORTS_AT_ONCE {
        let _ = writeln!(
            out,
            "    if (next == {upper}_LIMIT)\n        {name}_report();"
        );
    }
    if name == FLUSHES_AT_ONCE {
        let _ = writeln!(
            out,
            "    if ({name}_changes % 1000 == 0)\n        storage_flush();"
        );
    }
    let _ = write!(
        out,
        "}}\n\nvoid {name}_poll(void)\n{{\n    static uint32_t rounds;\n    if (++rounds % {} != 0)\n        return;\n",
        5 + at % 9
    );
    if reports {
        let _ = writeln!(
            out,
            "    if ({name}_reported != {name}_changes)\n        {name}_report();"
        );
    }
    if flushes {
        out += "    storage_flush();\n";
    }
    if !reports && !flushes {
        let _ = writeln!(
            out,
            "    if ({name}_value != storage_get({upper}_KEY))\n        {name}_changes++;"
        );
    }
    out + "}\n"
}

fn main_file() -> String {
    let mut out =
        String::from("#include \"board.h\"\n#include \"events.h\"\n#include \"serial.h\"\n");
    let mut names = NAMES;
    names.sort_unstable();
    for name in names {
        let _ = writeln!(out, "#include \"{name}.h\"");
    }
    let size = NAMES.len() / LAYERS;
    let groups = ["ui", "house", "control", "output", "sensor", "system"];
    for (group, modules) in groups.iter().zip(NAMES.chunks(size)) {
        let _ = write!(
            out,
            "\nstatic void {group}_task(void *argument)\n{{\n    for (;;) {{\n"
        );
        for name in modules {
            let _ = writeln!(out, "        {name}_poll();");
        }
        out += "        vTaskDelay(10);\n    }\n}\n";
    }
    out += "\nstatic void screen_task(void *argument)\n{\n    for (;;)\n        GPIOD->DR = \
            events_wait();\n}\n\nint main(void)\n{\n    serial_init();\n";
    for (number, group) in groups.iter().enumerate() {
        let _ = writeln!(
            out,
            "    xTaskCreate({group}_task, \"{group}\", 128, 0, {}, 0);",
            1 + number % 3
        );
    }
    out + "    xTaskCreate(screen_task, \"screen\", 128, 0, 4, 0);\n    vTaskStartScheduler();\n    return 0;\n}\n"
}

fn command_file() -> String {
    let commands = commands();
    let mut out = String::from("#include \"commands.h\"\n");
    let mut sorted = commands.clone();
    sorted.sort_unstable();
    for name in sorted {
        let _ = writeln!(out, "#include \"{name}.h\"");
    }
    out += "\ntypedef void (*command_t)(uint32_t argument);\n\nstatic const command_t commands[] = {\n";
    for (number, name) in commands.iter().enumerate() {
        let _ = writeln!(out, "    [{number}] = {name}_update,");
    }
    out + "};\n\nvoid commands_run(uint8_t number, uint32_t argument)\n{\n    if (number < sizeof \
           commands / sizeof commands[0])\n        commands[number](argument);\n}\n"
}

pub fn write(folder: &Path) -> std::io::Result<()> {
    for (at, name) in NAMES.iter().enumerate() {
        std::fs::write(folder.join(format!("{name}.c")), module(at))?;
        let upper = name.to_uppercase();
        let header = format!(
            "#ifndef {upper}_H\n#define {upper}_H\n#include <stdint.h>\n\nuint32_t {name}_get(void);\n\
             void {name}_update(uint32_t value);\nvoid {name}_poll(void);\n#endif\n"
        );
        std::fs::write(folder.join(format!("{name}.h")), header)?;
    }
    std::fs::write(folder.join("main.c"), main_file())?;
    std::fs::write(folder.join("commands.c"), command_file())
}
