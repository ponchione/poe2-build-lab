#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LOCK_FILE="${ROOT_DIR}/vendor.lock"
RUNTIME_DIR="${ROOT_DIR}/.runtime"
BIN_DIR="${RUNTIME_DIR}/bin"
LIB_DIR="${RUNTIME_DIR}/lib"
MANIFEST="${RUNTIME_DIR}/manifest.json"
POB_SRC_DIR="${ROOT_DIR}/vendor/PathOfBuilding-PoE2/src"

FORCE=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --force)
      FORCE=1
      shift
      ;;
    -h|--help)
      echo "Usage: ./scripts/setup-luajit.sh [--force]"
      exit 0
      ;;
    *)
      echo "Unknown argument: $1" >&2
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

LUAJIT_REV="$(read_lock luajit rev)"
LUAUTF8_REV="$(read_lock luautf8 rev)"
LUAUTF8_TAG="$(read_lock luautf8 tag)"

if [[ -z "${LUAJIT_REV}" || -z "${LUAUTF8_REV}" ]]; then
  echo "Failed to parse [luajit] / [luautf8] pins from ${LOCK_FILE}" >&2
  exit 1
fi

smoke_test_syntax_and_utf8() {
  [[ -x "${BIN_DIR}/luajit" ]] || return 1
  [[ -f "${LIB_DIR}/lua-utf8.so" ]] || return 1
  env -u LUA_INIT -u LUA_INIT_5_1 LUA_CPATH="${LIB_DIR}/?.so;;" "${BIN_DIR}/luajit" -e '
    local x = 1
    x += 41
    assert(x == 42, "+= operator failed")
    local s = "poe"
    s ..= "2"
    assert(s == "poe2", "..= operator failed")
    local sum = 0
    for i = 1, 5 do
      if i == 3 then continue end
      sum += i
    end
    assert(sum == 12, "continue failed")
    local t = { a = { b = 7 } }
    local nil_t = nil
    assert(t?.a?.b == 7, "?. non-nil failed")
    assert(nil_t?.a == nil, "?. nil failed")
    local utf8 = require("lua-utf8")
    assert(utf8.len("Wraeclast — 流放之路2") == 17, "lua-utf8 failed")
  '
}

smoke_test_pob2() {
  if [[ ! -f "${POB_SRC_DIR}/HeadlessWrapper.lua" ]]; then
    echo "[setup-luajit] Skipping PoB2 boot smoke test (${POB_SRC_DIR}/HeadlessWrapper.lua not found; run ./scripts/sync-upstream.sh first)." >&2
    return 1
  fi
  (
    cd "${POB_SRC_DIR}"
    err_log="$(mktemp "${TMPDIR:-/tmp}/poe2lab-smoke-stderr.XXXXXX")"
    trap 'rm -f "${err_log}"' EXIT
    if ! env -u REGENERATE_MOD_CACHE -u CI -u LUA_INIT -u LUA_INIT_5_1 \
      LUA_PATH="../runtime/lua/?.lua;../runtime/lua/?/init.lua;;" \
      LUA_CPATH="${LIB_DIR}/?.so;;" \
      "${BIN_DIR}/luajit" -e '
        local _stderr = io.stderr
        _G.print = function(...)
          local parts = {}
          for i = 1, select("#", ...) do parts[i] = tostring(select(i, ...)) end
          _stderr:write(table.concat(parts, "\t"), "\n")
        end
        dofile("HeadlessWrapper.lua")
        assert(not (__mainObject__ and __mainObject__.promptMsg), "PoB2 promptMsg: " .. tostring(__mainObject__ and __mainObject__.promptMsg))
        assert(build and build.calcsTab, "build.calcsTab missing")
        build.calcsTab:BuildOutput()
        local out = build.calcsTab.mainOutput
        assert(out and type(out.Life) == "number" and out.Life > 0, "mainOutput.Life missing or invalid")
        io.stdout:write(string.format("POB2_SMOKE_OK life=%g tree=%s\n", out.Life, tostring(build.targetVersion or (build.spec and build.spec.treeVersion))))
      ' 2>"${err_log}"; then
      echo "[setup-luajit] PoB2 boot smoke test failed; captured stderr:" >&2
      cat "${err_log}" >&2
      exit 1
    fi
  )
}

manifest_matches() {
  [[ -f "${MANIFEST}" ]] || return 1
  grep -q "\"luajit_rev\": \"${LUAJIT_REV}\"" "${MANIFEST}" \
    && grep -q "\"luautf8_rev\": \"${LUAUTF8_REV}\"" "${MANIFEST}"
}

mkdir -p "${BIN_DIR}" "${LIB_DIR}"

if [[ "${FORCE}" -eq 0 ]] && manifest_matches && smoke_test_syntax_and_utf8; then
  echo "==> Existing .runtime/ matches vendor.lock and passed syntax/lua-utf8 checks."
else
  for cmd in curl tar make "${CC:-gcc}"; do
    if ! command -v "${cmd}" >/dev/null 2>&1; then
      echo "Missing required build tool: ${cmd}" >&2
      exit 1
    fi
  done

  WORKDIR="$(mktemp -d "${TMPDIR:-/tmp}/poe2lab-luajit.XXXXXX")"
  trap 'rm -rf "${WORKDIR}"' EXIT

  JOBS="$(nproc 2>/dev/null || echo 4)"

  echo "==> Downloading & compiling LuaJIT (${LUAJIT_REV:0:12}) with ${JOBS} jobs..."
  LUAJIT_SRC="${WORKDIR}/luajit"
  mkdir -p "${LUAJIT_SRC}"
  curl -fsSL "https://github.com/LuaJIT/LuaJIT/archive/${LUAJIT_REV}.tar.gz" \
    | tar -xz --strip-components=1 -C "${LUAJIT_SRC}"

  make -C "${LUAJIT_SRC}/src" -j"${JOBS}" BUILDMODE=static amalg
  cp -f "${LUAJIT_SRC}/src/luajit" "${BIN_DIR}/luajit"
  chmod +x "${BIN_DIR}/luajit"

  echo "==> Downloading & compiling starwing/luautf8 (${LUAUTF8_TAG} / ${LUAUTF8_REV:0:12})..."
  LUAUTF8_SRC="${WORKDIR}/luautf8"
  mkdir -p "${LUAUTF8_SRC}"
  curl -fsSL "https://github.com/starwing/luautf8/archive/${LUAUTF8_REV}.tar.gz" \
    | tar -xz --strip-components=1 -C "${LUAUTF8_SRC}"

  "${CC:-gcc}" -O2 -fPIC -shared \
    -I"${LUAJIT_SRC}/src" \
    "${LUAUTF8_SRC}/lutf8lib.c" \
    -o "${LIB_DIR}/lua-utf8.so"

  echo "==> Verifying extended LuaJIT syntax and lua-utf8..."
  smoke_test_syntax_and_utf8

  LUAJIT_VER="$("${BIN_DIR}/luajit" -v | head -n 1)"
  BUILT_AT="$(date -u +"%Y-%m-%dT%H:%M:%SZ")"
  cat > "${MANIFEST}" <<EOF
{
  "luajit_rev": "${LUAJIT_REV}",
  "luautf8_rev": "${LUAUTF8_REV}",
  "luautf8_tag": "${LUAUTF8_TAG}",
  "luajit_version": "${LUAJIT_VER}",
  "built_at": "${BUILT_AT}"
}
EOF
fi

echo "==> Running headless PathOfBuilding-PoE2 boot smoke test..."
smoke_test_pob2
echo "==> Runtime ready: ${RUNTIME_DIR}"
