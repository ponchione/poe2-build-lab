#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VENDOR_DIR="${ROOT_DIR}/vendor"
LOCK_FILE="${ROOT_DIR}/vendor.lock"
UPDATE_MODE=0

usage() {
  cat <<'EOF'
Usage: ./scripts/sync-upstream.sh [--update]

Default: checks out the exact commits pinned in vendor.lock into vendor/.
--update: fetches latest PathOfBuilding-PoE2 (dev) and poe2-skilltree-export (main),
          updates vendor.lock in place, and prints the regression command.
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --update) UPDATE_MODE=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) echo "Unknown argument: $1" >&2; usage >&2; exit 1 ;;
  esac
done

[[ -f "${LOCK_FILE}" ]] || { echo "Missing ${LOCK_FILE}" >&2; exit 1; }

read_lock() {
  awk -v sec="[$1]" -v k="$2" '
    $0 == sec { in_sec = 1; next }
    /^\[/ { in_sec = 0 }
    in_sec && $0 ~ "^" k "[[:space:]]*=" {
      sub("^" k "[[:space:]]*=[[:space:]]*\"", "")
      sub("\".*$", "")
      print
      exit
    }
  ' "${LOCK_FILE}"
}

update_lock_rev() {
  local tmp
  tmp="$(mktemp)"
  awk -v sec="[$1]" -v rev="$2" -v tag="${3:-}" '
    $0 == sec { in_sec = 1; tag_written = 0; print; next }
    /^\[/ { in_sec = 0; print; next }
    in_sec && /^tag[[:space:]]*=/ {
      if (tag != "") { print "tag = \"" tag "\""; tag_written = 1 }
      next
    }
    in_sec && /^rev[[:space:]]*=/ {
      if (tag != "" && !tag_written) { print "tag = \"" tag "\""; tag_written = 1 }
      print "rev = \"" rev "\""
      next
    }
    { print }
  ' "${LOCK_FILE}" > "${tmp}"
  mv "${tmp}" "${LOCK_FILE}"
}

configure_pob_sparse() {
  local dir="$1"
  git -C "${dir}" sparse-checkout init --no-cone
  cat <<'EOF' > "${dir}/.git/info/sparse-checkout"
/*
!/runtime-win32.zip
!/src/Assets/
!/src/TreeData/0_1/
!/src/TreeData/0_2/
!/src/TreeData/0_3/
!/src/TreeData/0_4/
!/src/TreeData/0_5/
!*.png
!*.jpg
!*.jpeg
!*.dds
!*.webp
!*.zst
EOF
}

sync_repo() {
  local section="$1" name="$2" sparse="$3" fetch_tags="$4"
  local repo branch rev dir
  repo="$(read_lock "${section}" repo)"
  branch="$(read_lock "${section}" branch)"
  rev="$(read_lock "${section}" rev)"
  dir="${VENDOR_DIR}/${name}"

  if [[ ! -d "${dir}/.git" ]]; then
    if [[ "${sparse}" -eq 1 ]]; then
      echo "==> Cloning ${name} (${branch}, sparse checkout excluding heavy UI art)..."
      git clone --depth 1 --single-branch --branch "${branch}" --filter=blob:none --no-checkout "${repo}" "${dir}"
      configure_pob_sparse "${dir}"
      git -C "${dir}" checkout
    else
      echo "==> Cloning ${name}..."
      git clone --depth 1 --single-branch --branch "${branch}" "${repo}" "${dir}"
    fi
  fi

  if [[ "${UPDATE_MODE}" -eq 1 ]]; then
    echo "==> Updating ${name} (${branch})..."
    if [[ "${fetch_tags}" -eq 1 ]]; then
      git -C "${dir}" fetch --depth 1 --tags origin "${branch}"
    else
      git -C "${dir}" fetch --depth 1 origin "${branch}"
    fi
    git -C "${dir}" checkout -f --detach FETCH_HEAD
    rev="$(git -C "${dir}" rev-parse HEAD)"
    update_lock_rev "${section}" "${rev}" "$(git -C "${dir}" describe --tags --exact-match HEAD 2>/dev/null || true)"
  else
    local current
    current="$(git -C "${dir}" rev-parse HEAD 2>/dev/null || true)"
    if [[ "${current}" != "${rev}" ]]; then
      echo "==> Checking out locked ${name} (${rev:0:12})..."
      git -C "${dir}" fetch --depth 1 origin "${rev}"
      git -C "${dir}" checkout -f --detach "${rev}"
    else
      echo "==> ${name} already at locked ${rev:0:12}"
    fi
  fi
}

mkdir -p "${VENDOR_DIR}"
sync_repo skilltree poe2-skilltree-export 0 1
sync_repo pob2 PathOfBuilding-PoE2 1 0

echo "==> Upstream summary:"
echo "  poe2-skilltree-export: $(git -C "${VENDOR_DIR}/poe2-skilltree-export" rev-parse HEAD) ($(git -C "${VENDOR_DIR}/poe2-skilltree-export" log -1 --format=%ci))"
echo "  PathOfBuilding-PoE2:   $(git -C "${VENDOR_DIR}/PathOfBuilding-PoE2" rev-parse HEAD) ($(git -C "${VENDOR_DIR}/PathOfBuilding-PoE2" log -1 --format=%ci))"

if [[ "${UPDATE_MODE}" -eq 1 ]]; then
  echo ""
  echo "Updated vendor.lock. Next: run 'make ingest && make regress' (or use 'make bump-upstream')."
fi
