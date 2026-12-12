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
    --update)
      UPDATE_MODE=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "Unknown argument: $1" >&2
      usage >&2
      exit 1
      ;;
  esac
done

if [[ ! -f "${LOCK_FILE}" ]]; then
  echo "Missing ${LOCK_FILE}" >&2
  exit 1
fi

read_lock() {
  local section="$1"
  local key="$2"
  awk -v sec="[${section}]" -v k="${key}" '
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
  local section="$1"
  local new_rev="$2"
  local new_tag="${3:-}"
  local tmp
  tmp="$(mktemp)"
  awk -v sec="[${section}]" -v rev="${new_rev}" -v tag="${new_tag}" '
    $0 == sec { in_sec = 1; tag_written = 0; print; next }
    /^\[/ { in_sec = 0; print; next }
    in_sec && /^tag[[:space:]]*=/ {
      if (tag != "") {
        print "tag = \"" tag "\""
        tag_written = 1
      }
      next
    }
    in_sec && /^rev[[:space:]]*=/ {
      if (tag != "" && !tag_written) {
        print "tag = \"" tag "\""
        tag_written = 1
      }
      print "rev = \"" rev "\""
      next
    }
    { print }
  ' "${LOCK_FILE}" > "${tmp}"
  mv "${tmp}" "${LOCK_FILE}"
}

SKILLTREE_REPO="$(read_lock skilltree repo)"
SKILLTREE_BRANCH="$(read_lock skilltree branch)"
SKILLTREE_REV="$(read_lock skilltree rev)"

POB_REPO="$(read_lock pob2 repo)"
POB_BRANCH="$(read_lock pob2 branch)"
POB_REV="$(read_lock pob2 rev)"

mkdir -p "${VENDOR_DIR}"

sync_skilltree() {
  local dir="${VENDOR_DIR}/poe2-skilltree-export"
  if [[ ! -d "${dir}/.git" ]]; then
    echo "==> Cloning poe2-skilltree-export..."
    git clone --depth 1 --single-branch --branch "${SKILLTREE_BRANCH}" "${SKILLTREE_REPO}" "${dir}"
  fi

  if [[ "${UPDATE_MODE}" -eq 1 ]]; then
    echo "==> Updating poe2-skilltree-export (${SKILLTREE_BRANCH})..."
    git -C "${dir}" fetch --depth 1 --tags origin "${SKILLTREE_BRANCH}"
    git -C "${dir}" checkout -f --detach FETCH_HEAD
    SKILLTREE_REV="$(git -C "${dir}" rev-parse HEAD)"
    local exact_tag
    exact_tag="$(git -C "${dir}" describe --tags --exact-match HEAD 2>/dev/null || true)"
    update_lock_rev skilltree "${SKILLTREE_REV}" "${exact_tag}"
  else
    local current
    current="$(git -C "${dir}" rev-parse HEAD 2>/dev/null || true)"
    if [[ "${current}" != "${SKILLTREE_REV}" ]]; then
      echo "==> Checking out locked poe2-skilltree-export (${SKILLTREE_REV:0:12})..."
      git -C "${dir}" fetch --depth 1 origin "${SKILLTREE_REV}"
      git -C "${dir}" checkout -f --detach "${SKILLTREE_REV}"
    else
      echo "==> poe2-skilltree-export already at locked ${SKILLTREE_REV:0:12}"
    fi
  fi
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

sync_pob2() {
  local dir="${VENDOR_DIR}/PathOfBuilding-PoE2"
  if [[ ! -d "${dir}/.git" ]]; then
    echo "==> Cloning PathOfBuilding-PoE2 (${POB_BRANCH}, sparse checkout excluding heavy UI art)..."
    git clone --depth 1 --single-branch --branch "${POB_BRANCH}" --filter=blob:none --no-checkout \
      "${POB_REPO}" "${dir}"
    configure_pob_sparse "${dir}"
    git -C "${dir}" checkout
  fi

  if [[ "${UPDATE_MODE}" -eq 1 ]]; then
    echo "==> Updating PathOfBuilding-PoE2 (${POB_BRANCH})..."
    git -C "${dir}" fetch --depth 1 origin "${POB_BRANCH}"
    git -C "${dir}" checkout -f --detach FETCH_HEAD
    POB_REV="$(git -C "${dir}" rev-parse HEAD)"
    local exact_tag
    exact_tag="$(git -C "${dir}" describe --tags --exact-match HEAD 2>/dev/null || true)"
    update_lock_rev pob2 "${POB_REV}" "${exact_tag}"
  else
    local current
    current="$(git -C "${dir}" rev-parse HEAD 2>/dev/null || true)"
    if [[ "${current}" != "${POB_REV}" ]]; then
      echo "==> Checking out locked PathOfBuilding-PoE2 (${POB_REV:0:12})..."
      git -C "${dir}" fetch --depth 1 origin "${POB_REV}"
      git -C "${dir}" checkout -f --detach "${POB_REV}"
    else
      echo "==> PathOfBuilding-PoE2 already at locked ${POB_REV:0:12}"
    fi
  fi
}

sync_skilltree
sync_pob2

echo "==> Upstream summary:"
echo "  poe2-skilltree-export: $(git -C "${VENDOR_DIR}/poe2-skilltree-export" rev-parse HEAD) ($(git -C "${VENDOR_DIR}/poe2-skilltree-export" log -1 --format=%ci))"
echo "  PathOfBuilding-PoE2:   $(git -C "${VENDOR_DIR}/PathOfBuilding-PoE2" rev-parse HEAD) ($(git -C "${VENDOR_DIR}/PathOfBuilding-PoE2" log -1 --format=%ci))"

if [[ "${UPDATE_MODE}" -eq 1 ]]; then
  echo ""
  echo "Updated vendor.lock. Next: run regression verification once M1 is available:"
  echo "  cargo run -- regress"
fi
