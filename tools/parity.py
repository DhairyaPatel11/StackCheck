"""Compares puncover-rs --compat with the original Puncover 0.8.0.

Run with the Python that has puncover installed:

    python tools/parity.py PUNCOVER_RS GCC_PREFIX FIRMWARE.elf [--su DIR] [--posix]

Every page and the stack report of every function are compared: text, links,
bars and labels, but not white space or the page frame.
"""

import argparse
import contextlib
import io
import json
import logging
import pathlib
import re
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
from html.parser import HTMLParser
from pathlib import Path

import puncover.collector as pc
import puncover.gcc_tools as gt
import werkzeug
from puncover import puncover as original
from puncover import renderers


class Reader(HTMLParser):
    """Reduces a page to what a reader sees and can click."""

    def __init__(self, url):
        super().__init__()
        self.url = url
        self.depth, self.on, self.parts = 0, False, []

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if attrs.get("id") == "inner_content":
            self.on = True
        if attrs.get("id") == "page-footer":
            self.on = False
        if not self.on:
            return
        if tag == "a":
            link = urllib.parse.urljoin("http://localhost" + self.url, attrs.get("href", ""))
            self.parts.append("[" + urllib.parse.unquote(link).replace("\\", "/") + "]")
        if "label" in attrs.get("class", ""):
            self.parts.append("{" + attrs["class"] + "}")
        if "linear-gradient" in attrs.get("style", ""):
            self.parts.append("{" + ",".join(re.findall(r"\d+(?:\.\d+)?%", attrs["style"])) + "}")
        if tag in ("tr", "h1", "h2", "pre"):
            self.parts.append("\0")

    def handle_data(self, data):
        if self.on:
            self.parts.append(data)


def reduce(page, url):
    reader = Reader(url)
    reader.feed(page)
    lines = "".join(reader.parts).split("\0")
    return [t for t in (re.sub(r"\s+", "", line) for line in lines) if t]


def main():
    sys.stdout.reconfigure(encoding="utf8")
    parser = argparse.ArgumentParser()
    parser.add_argument("port_exe")
    parser.add_argument("gcc")
    parser.add_argument("elf")
    parser.add_argument("--su")
    parser.add_argument("--posix", action="store_true", help="use the rules of Linux and macOS")
    parser.add_argument("--every", type=int, default=1, help="compare every n-th function page")
    args = parser.parse_args()
    if args.posix:
        pc.Collector.parse_size_line_re = re.compile(
            r"^([\da-f]{8,16})\s+([\da-f]{8,16})\s+(.)\s+(\w+)(\s+([^:]+):(\d+))?"
        )
        run = gt.GCCTools.gcc_tool_lines
        gt.GCCTools.gcc_tool_lines = lambda *a, **k: [
            line.replace("\r\n", "\n") for line in run(*a, **k)
        ]

        # Windows shows /home/x as \\home\\x, so strip the root here instead.
        normalize = pc.Collector.normalize_files_paths

        def without_root(self, base):
            for symbol in self.all_symbols():
                if str(symbol.get("path", "")).startswith("\\"):
                    symbol["path"] = pathlib.Path(str(symbol["path"])[1:])
            normalize(self, base)

        pc.Collector.normalize_files_paths = without_root

    pc.warning = lambda *a: None
    logging.disable()
    elf = str(Path(args.elf).resolve())
    root = str(Path(elf).parent.parent)
    builder = original.create_builder(args.gcc, elf_file=elf, su_dir=args.su, src_root=root)
    with contextlib.redirect_stdout(io.StringIO()):
        builder.build_if_needed()
    collector = builder.collector
    renderers.register_jinja_filters(original.app.jinja_env)
    renderers.register_urls(original.app, collector)
    # Puncover pins an older Flask, whose test client needs this attribute.
    if not hasattr(werkzeug, "__version__"):
        werkzeug.__version__ = "3"
    client = original.app.test_client()

    functions = list(collector.all_functions())
    names = sorted({f["display_name"] for f in functions})
    paths = [collector.qualified_symbol_name(f) for f in functions]
    urls = ["/", "/all/", "/rack/", "/path/not/there/", "/symbol/not_there"]
    for sort in ("name_desc", "code_asc", "code_desc", "stack_desc", "vars_desc"):
        urls += [f"/?sort={sort}", f"/all/?sort={sort}"]
    elements = [str(p) for p in collector.file_elements if str(p) != "."]
    urls += ["/path/" + urllib.parse.quote(p) + "/" for p in elements]
    urls += ["/path/" + urllib.parse.quote(p) + "/" for p in paths[:: args.every]]

    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
    mode = "--compat=posix" if args.posix else "--compat"
    problems = crashes = 0
    with tempfile.TemporaryDirectory() as folder:
        report = str(Path(folder) / "r")
        config = Path(folder) / "c.yaml"
        config.write_text(
            "report-max-static-stack-usage:\n" + "".join(f"  - '{n}:::100'\n" for n in names),
            encoding="utf8",
        )
        command = [str(Path(args.port_exe).resolve()), elf, "--gcc-tools-base", args.gcc, "--src-root", root, mode]
        command += ["--no-open-browser", "--port", str(port), "--generate-report"]
        command += ["--report-filename", report, "--config", str(config)]
        if args.su:
            command += ["--build-dir", args.su]
        server = subprocess.Popen(command, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        base = f"http://127.0.0.1:{port}"
        try:
            for _ in range(300):
                try:
                    urllib.request.urlopen(base + "/").close()
                    break
                except urllib.error.URLError:
                    if server.poll() is not None:
                        sys.exit("puncover-rs stopped")
                    time.sleep(0.1)
            ours = json.loads(Path(report + ".json").read_text(encoding="utf8"))
            theirs = collector.report_max_static_stack_usages_from_function_names(
                [n + ":::100" for n in names], "json"
            )
            if ours["no_tag"]["stack_report"] != theirs:
                a, b = ours["no_tag"]["stack_report"], theirs
                for name in {**a, **b}:
                    if a.get(name) != b.get(name):
                        problems += 1
                        if problems <= 3:
                            print("REPORT", name, "\n  port    ", a.get(name), "\n  original", b.get(name))

            # No markup: the original does not escape pasted text, the port does.
            snippet = " + ".join(f["name"] for f in functions[:40]) + " & other"
            for url in urls + ["POST"]:
                data = None
                if url == "POST":
                    data = urllib.parse.urlencode({"snippet": snippet}).encode()
                    mine = client.post("/rack/", data={"snippet": snippet})
                    url = "/rack/"
                else:
                    with contextlib.redirect_stdout(io.StringIO()):
                        mine = client.get(url)
                if mine.status_code == 500:
                    crashes += 1
                    continue
                try:
                    with urllib.request.urlopen(base + url.replace("%5C", "/"), data=data) as answer:
                        status, body = answer.status, answer.read().decode()
                except urllib.error.HTTPError as error:
                    status, body = error.code, ""
                same = status == mine.status_code
                a, b = [], []
                if same and status == 200:
                    a, b = reduce(body, url), reduce(mine.get_data(as_text=True), url)
                    same = a == b
                if not same:
                    problems += 1
                    if problems <= 6:
                        print("PAGE", url, status, mine.status_code, len(a), len(b))
                        for x, y in zip(a, b):
                            if x != y:
                                at = next((i for i, (c, d) in enumerate(zip(x, y)) if c != d), 0)
                                at = max(0, at - 60)
                                print("  port    ", x[at : at + 200])
                                print("  original", y[at : at + 200])
                                break
        finally:
            server.kill()
            server.wait()
    print(
        f"{Path(elf).name}: {len(names)} reports and {len(urls) + 1} pages compared, "
        f"{problems} different, original crashed on {crashes}"
    )
    sys.exit(problems > 0)


main()
