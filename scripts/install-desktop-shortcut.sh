#!/usr/bin/env bash
set -euo pipefail

dry_run=0
repo_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
distro="${WSL_DISTRO_NAME:-}"
shortcut_name="PoE2 Build Lab.lnk"

usage() {
    cat <<'EOF'
Usage: scripts/install-desktop-shortcut.sh [--dry-run] [--repo <path>] [--distro <name>]

Creates "PoE2 Build Lab.lnk" on the Windows user's Desktop via WSL2 powershell.exe
so double-clicking runs scripts/play-companion.sh (auto-update, rebuild if stale,
and launch `poe2lab ui --open --companion`).
EOF
}

while (($#)); do
    case "$1" in
        --dry-run)
            dry_run=1
            shift
            ;;
        --repo)
            if (($# < 2)); then
                echo "missing value for --repo" >&2
                exit 1
            fi
            repo_dir="$2"
            shift 2
            ;;
        --distro)
            if (($# < 2)); then
                echo "missing value for --distro" >&2
                exit 1
            fi
            distro="$2"
            shift 2
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "unknown argument: $1" >&2
            usage >&2
            exit 1
            ;;
    esac
done

escape_ps_single() {
    printf '%s' "$1" | sed "s/'/''/g"
}

launcher_script="${repo_dir}/scripts/play-companion.sh"
if [[ -n "$distro" ]]; then
    wsl_args="-d ${distro} -- ${launcher_script} --release"
else
    wsl_args="-- ${launcher_script} --release"
fi

ps_args="$(escape_ps_single "$wsl_args")"
ps_name="$(escape_ps_single "$shortcut_name")"

ps_script="\$ErrorActionPreference = 'Stop'; \$desktop = [Environment]::GetFolderPath('Desktop'); \$lnkPath = Join-Path \$desktop '${ps_name}'; \$shell = New-Object -ComObject WScript.Shell; \$shortcut = \$shell.CreateShortcut(\$lnkPath); \$shortcut.TargetPath = 'C:\\Windows\\System32\\wsl.exe'; \$shortcut.Arguments = '${ps_args}'; \$shortcut.Description = 'Path of Exile 2 Build Lab Companion Workbench'; \$shortcut.WindowStyle = 1; \$shortcut.Save(); Write-Output \$lnkPath"

if ((dry_run)); then
    printf 'shortcut_name: %s\n' "$shortcut_name"
    printf 'repo_dir:      %s\n' "$repo_dir"
    printf 'target_path:   C:\\Windows\\System32\\wsl.exe\n'
    printf 'arguments:     %s\n' "$wsl_args"
    printf 'powershell:    %s\n' "$ps_script"
    exit 0
fi

if ! command -v powershell.exe >/dev/null 2>&1; then
    echo "powershell.exe not found on PATH; run this script from WSL2 on Windows." >&2
    exit 1
fi

created_path="$(powershell.exe -NoProfile -NonInteractive -InputFormat None -Command "$ps_script" < /dev/null | tr -d '\r')"
printf 'Created Windows Desktop shortcut: %s\n' "$created_path"
