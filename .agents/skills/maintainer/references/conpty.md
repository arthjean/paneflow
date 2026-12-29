# Windows PTY runtime

Paneflow embeds the Microsoft `conpty.dll` and `OpenConsole.exe` pair from
the stable Microsoft.Windows.Console.ConPTY package 1.25.261221001, attached to
the [Windows Terminal 1.25.3551.0 release](https://github.com/microsoft/terminal/releases/tag/v1.25.3551.0).
nuget.org stops at 1.25.261218001, whose `OpenConsole.exe` crashes on
processors without AVX ([#21082](https://github.com/microsoft/terminal/issues/21082)).
The package supports Windows 10 build 17763 and later. The currently shipping
Windows target is x86_64 MSVC, matching the libghostty archive manifest.

Run `scripts/fetch-conpty.ps1` with PowerShell 7 before building on Windows.
`scripts/dev.ps1` and the CI native-dependency action run it automatically.
The script verifies both the package and each extracted binary against
`manifest.json`. Cargo verifies the binary hashes again before embedding them;
it does not download dependencies from the build script. The binaries stay in
the ignored `prebuilt/` directory. Updating the pin requires updating the
package URL, version and all hashes together.

The shared `paneflow_host::pty::open` entry point installs these embedded bytes
under Paneflow's `cache/conpty/<version>/<target>/` on a worker thread. Installation
is locked across processes, checks existing bytes and replaces incomplete files
atomically. The runtime loads the DLL by absolute path with a restricted dependency
search path before `portable-pty` resolves its ConPTY functions. The DLL stays
loaded for the process lifetime. Missing or unusable embedded runtimes produce a
session startup error. No Windows Terminal installation or system update is needed.

This avoids the older system ConPTY VT renderer, which can emit a DEC 2026 end
marker before restoring the cursor. Modern OpenConsole preserves that ordering.
The regression test `cargo nextest run --locked -p paneflow-host --test integration conpty`
runs a real child in the production PTY and checks the libghostty cursor at the
exact end of the synchronized update, regardless of how pipe reads are split.
It does not exercise GPU presentation.

ConPTY 1.25 asks the terminal for its cursor (`CSI 6 n`) after a resize or a
sequence it does not know, the next time a program reads the console state. It
waits up to 500 ms, so the host must keep answering. Text written after an image
lands below it for this reason. `vendor/portable-pty` opens the console without
`PSEUDOCONSOLE_INHERIT_CURSOR`: with it, 1.25 types a first answer that takes
more than a second into the program.

ConPTY 1.25 drops an APC string sent to a program that reads keys, such as the
Kitty graphics reply. `application_commands_as_keys` sends these strings as
Win32 key records, which reach every program. The upstream fix
([#20953](https://github.com/microsoft/terminal/pull/20953)) is not in 1.25.
`cargo nextest run --locked -p paneflow-host --lib pty::` covers these cases.

`OpenConsole.exe` ends once its last client does. When the server dies, it sends
the close event to its clients once, and a program that has not finished joining
the console misses it and stays, hidden, with its console. Two things cover it:

- The first program of a pane is born in the job of the pane
  (`spawn_command_in_jobs`). That job ends it with the server until Windows has
  initialized it (`wait_until_started`), and no longer after that: the program
  then gets the event, can save, or live on if it is windowed. Windows refuses a
  job at birth for a Store program, such as `pwsh.exe` from the Store, and the
  refused job takes no Store program afterwards: give the program a new job right
  after its creation. What a Store program starts belongs to no job of the pane,
  so only its parents link it to the pane.
- `paneflow-server guard-consoles` starts with the first console and waits for
  the end of the server. It gives the programs the time Windows gives a closed
  program to save, twice over and at least 10 seconds, then ends the ones still
  attached to a console of the server, and those that never started because the
  program creating them ended. It finds those through a second job, without any
  limit, that holds the programs of every ordinary pane. A detached or windowed
  program, or one with a console of its own, is not attached to that console and
  lives on. Windows reuses process IDs, so the guard keeps a handle on each
  program it links to the server: a doubtful link spares the program.
  It inherits nothing, so it starts while another program is still being created.
  It is created suspended, receives a handle on the server and one on that second
  job, then outlives the server: a guard that Windows or an antivirus holds back
  still does its work once released. Do not create it running: Windows ends a
  process that has not run yet with its creator when it was not created suspended.
  One thread starts the guard, replaces it when it ends, and starts another when
  it has not answered. Terminals opened before the first guard exists wait for it
  once, all together, for two seconds at most. That is shorter than the five
  seconds after which the host refuses a ninth pending launch. After an orderly
  stop that ended every program and console, the server ends a guard that has not
  answered: held back, it would keep `paneflow-server.exe` locked.

The upstream sources are [microsoft/terminal](https://github.com/microsoft/terminal),
particularly `src/host/_stream.cpp` (`WriteCharsVT`) and
`src/winconpty/winconpty.cpp` (the adjacent OpenConsole host).
Microsoft licenses this package under MIT. [LICENSE](../../../../native/conpty/LICENSE) is embedded and
installed alongside both binaries.
