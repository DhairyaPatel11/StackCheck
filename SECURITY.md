# Security

Firmware, reports, `.su` files and settings may come from somebody else.
Neither program should crash, use up the computer, run anything, or print forged
output because of what such a file contains. If one does, please report it through
**Security > Report a vulnerability** on GitHub, not in a public issue.

What is done about it:

- No `unsafe` code and no dependencies. Bad input ends with exit code 2.
- `tests/security.rs` feeds both programs damaged files.
  `STACKCHECK_FUZZ=500000 cargo test --release --test security` runs longer.
- Names from the firmware cannot add HTML, terminal codes or GitHub commands.
- The web pages of `stackcheck-pages` listen on this computer only, run no scripts, and
  refuse requests made under another website's name. With `--host`, everyone who can
  reach that address can read the pages; there is no password.
- A `stackcheck_pages.yaml` found in the current folder cannot choose programs to
  run. Pass it with `-c` if you trust it. With `--compat` it is trusted, as in older versions.

`stackcheck-pages` runs `objdump`, `nm` and `c++filt` from your toolchain on the firmware.
Their own bugs are outside this project.
