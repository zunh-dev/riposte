# Spec Delta

## MODIFIED Requirements

### Requirement: Validated pull request browser launching

Browser opening MUST accept only a validated pull request identifier and build URLs exclusively as `https://github.com/<owner>/<repo>/pull/<number>`. Inside Rex, Riposte MUST try `rex open <url>` first, then fall back to `open <url>` on macOS, `xdg-open <url>` on standard Linux, or on Linux under WSL 2: `xdg-open` when `BROWSER` is set, else `wslview`, else Windows `explorer.exe` (accepting exit status 0 or 1), falling back to `xdg-open`.

#### Scenario: Browser launch tries Rex open first and falls back to OS launcher

- **WHEN** Riposte opens `acme/web-app#95` inside Rex and `rex open` fails (or outside Rex)
- **THEN** Riposte passes exclusively `https://github.com/acme/web-app/pull/95` via argv to `rex open` and falls back cleanly to `open` or `xdg-open`

#### Scenario: WSL 2 browser launch opens the canonical URL via Windows host without shell wrapper

- **WHEN** Riposte opens `acme/web-app#95` on Linux under WSL 2 (`WSL_DISTRO_NAME` or `WSL_INTEROP` set) without `BROWSER` or `wslview`
- **THEN** Riposte invokes Windows `explorer.exe` via argv with exclusively `https://github.com/acme/web-app/pull/95` and treats exit status `0` or `1` as success

#### Scenario: WSL 2 browser launch honors explicit BROWSER or wslview before explorer.exe

- **WHEN** Riposte opens `acme/web-app#95` on Linux under WSL 2 with `BROWSER` set alongside `xdg-open`, or with `wslview` on `PATH`
- **THEN** Riposte tries `xdg-open` (when `BROWSER` is set) or `wslview` first, and falls back cleanly to Windows `explorer.exe` if the preferred launcher fails
