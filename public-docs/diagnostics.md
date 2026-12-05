# Collect ZManager diagnostics

Open **About** and select **Copy Diagnostics**. This copies system and app information with recent diagnostic events. On macOS it also includes recent Finder extension events. The **Diagnostic log** row in About shows the active file path.

ZManager writes diagnostic events to `zmanager-diagnostics.log`. At the 4 MiB rollover threshold, it moves the active file to `zmanager-diagnostics.previous.log` and starts a fresh file. Windows normally writes to `logs` beside the executable and uses a per-user folder if that location is unavailable. On Linux, use the path shown in About. On macOS, follow the log as it grows with:

```sh
tail -F "$HOME/Library/Logs/org.tzap-org.zmanager/zmanager-diagnostics.log"
```

## Collect more detail for one launch

Quit ZManager completely, then launch it with `--verbose-diagnostics`.

- macOS — `open -a ZManager --args --verbose-diagnostics`
- Windows PowerShell — Run `& .\zmanager-desktop.exe --verbose-diagnostics` from the folder containing the executable.
- Linux — `zmanager-desktop --verbose-diagnostics`

You can also set `ZMANAGER_VERBOSE_DIAGNOSTICS=1` in the environment of the process that starts the app. Reproduce the issue, then use **Copy Diagnostics** or collect the log files. Quit and launch as usual to return to standard logging. A launch forwarded to a running instance keeps that instance's original logging setting.
