#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VENDOR_DIR="${ROOT_DIR}/vendor"
mkdir -p "${VENDOR_DIR}"

echo "==> Syncing grindinggear/poe2-skilltree-export (main / 1.0.0)..."
SKILLTREE_DIR="${VENDOR_DIR}/poe2-skilltree-export"
if [[ -d "${SKILLTREE_DIR}/.git" ]]; then
  git -C "${SKILLTREE_DIR}" pull --ff-only
else
  git clone --depth 1 --single-branch --branch main \
    https://github.com/grindinggear/poe2-skilltree-export.git \
    "${SKILLTREE_DIR}"
fi

echo "==> Syncing PathOfBuildingCommunity/PathOfBuilding-PoE2 (dev branch, sparse checkout excluding heavy UI art)..."
POB_DIR="${VENDOR_DIR}/PathOfBuilding-PoE2"
if [[ -d "${POB_DIR}/.git" ]]; then
  git -C "${POB_DIR}" pull --ff-only
else
  git clone --depth 1 --single-branch --branch dev --filter=blob:none --no-checkout \
    https://github.com/PathOfBuildingCommunity/PathOfBuilding-PoE2.git \
    "${POB_DIR}"
  git -C "${POB_DIR}" sparse-checkout init --no-cone
  cat <<'EOF' > "${POB_DIR}/.git/info/sparse-checkout"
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
  git -C "${POB_DIR}" checkout
fi

echo "==> Done! Upstream summary:"
echo "  poe2-skilltree-export: $(git -C "${SKILLTREE_DIR}" rev-parse --short HEAD) ($(git -C "${SKILLTREE_DIR}" log -1 --format=%ci))"
echo "  PathOfBuilding-PoE2:   $(git -C "${POB_DIR}" rev-parse --short HEAD) ($(git -C "${POB_DIR}" log -1 --format=%ci))"
