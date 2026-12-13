#!/bin/bash
set -euo pipefail

# Hardened ARMEL linker wrapper for Kanki:
# - Uses isolated mktemp directory with guaranteed EXIT cleanup.
# - Inspects ONLY explicit link inputs (never blindly scans /tmp or target/).
# - Copies and rewrites affected .o / .a / .rlib inputs inside $WORK_DIR so
#   Cargo's incremental .rlib cache is NEVER mutated in-place.
# - Fails loudly on any objcopy/ar error (zero silent `|| true`).

echo "[LINKER WRAPPER] Running isolated SQLite symbol-isolation pass before link..."

WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/kanki-link.XXXXXX")"
trap 'rm -rf "$WORK_DIR"' EXIT

SYMS_FILE="$WORK_DIR/sqlite_redefine.txt"
INPUTS_DIR="$WORK_DIR/inputs"
mkdir -p "$INPUTS_DIR"

declare -A SEEN_OBJECTS=()
declare -a OBJECTS=()

add_object() {
    local a="$1"
    if [ -f "$a" ] && [ -z "${SEEN_OBJECTS["$a"]:-}" ]; then
        SEEN_OBJECTS["$a"]=1
        OBJECTS+=("$a")
    fi
}

is_link_object_path() {
    local p="$1"
    [[ "$p" == *.rlib || "$p" == *.a || "$p" == *.o ]]
}

# Collect explicit link object/archive inputs from "$@" and any @response_file
for arg in "$@"; do
    if [[ "$arg" == @* ]] && [ -f "${arg#@}" ]; then
        while IFS= read -r line || [ -n "$line" ]; do
            clean="${line%\"}"
            clean="${clean#\"}"
            if is_link_object_path "$clean"; then
                add_object "$clean"
            fi
        done < "${arg#@}"
    elif is_link_object_path "$arg"; then
        add_object "$arg"
    fi
done

echo "[LINKER WRAPPER] Inspecting ${#OBJECTS[@]} explicit link inputs."

# 1. Extract all globally defined sqlite3_* symbols from explicit inputs
: > "$SYMS_FILE"
for obj in "${OBJECTS[@]}"; do
    # Note: nm emits a stderr notice for non-ELF `lib.rmeta` inside .rlib archives;
    # stdout still lists every ELF object member cleanly.
    arm-linux-gnueabi-nm -g --defined-only "$obj" 2>/dev/null \
        | awk '{if ($2 ~ /^[TDBRCVW]$/ && $3 ~ /^sqlite3_/) print $3, "anki_" $3}' >> "$SYMS_FILE" || true
done

declare -A REWRITTEN=()

is_elf_file() {
    local f="$1"
    local magic
    magic="$(od -An -N4 -tx1 "$f" | tr -d ' \n')"
    [ "$magic" = "7f454c46" ]
}

redefine_archive() {
    local orig="$1"
    local dest="$2"
    local extract_dir="$3"
    local abs_orig
    abs_orig="$(realpath "$orig")"
    mkdir -p "$extract_dir"

    local -a member_names=()
    while IFS= read -r m; do
        [ -n "$m" ] || continue
        member_names+=("$m")
    done < <(arm-linux-gnueabi-ar t "$abs_orig")

    if [ "${#member_names[@]}" -eq 0 ]; then
        cp "$abs_orig" "$dest"
        return 0
    fi

    # Detect duplicate member names (rare in .a archives) so extraction never clobbers files
    local has_dups=0
    if [ "$(printf '%s\n' "${member_names[@]}" | sort | uniq -d | wc -l)" -gt 0 ]; then
        has_dups=1
    fi

    (
        cd "$extract_dir"
        local -a pack_files=()
        if [ "$has_dups" -eq 0 ]; then
            arm-linux-gnueabi-ar x "$abs_orig"
            for m in "${member_names[@]}"; do
                if is_elf_file "$m"; then
                    arm-linux-gnueabi-objcopy --redefine-syms="$SYMS_FILE" "$m"
                fi
                pack_files+=("$m")
            done
        else
            declare -A occ=()
            local seq=0
            for m in "${member_names[@]}"; do
                seq=$((seq + 1))
                local count=$(( ${occ["$m"]:-0} + 1 ))
                occ["$m"]=$count
                arm-linux-gnueabi-ar xN "$count" "$abs_orig" "$m"
                local unique_name="${seq}_${m}"
                mv "$m" "$unique_name"
                if is_elf_file "$unique_name"; then
                    arm-linux-gnueabi-objcopy --redefine-syms="$SYMS_FILE" "$unique_name"
                fi
                pack_files+=("$unique_name")
            done
        fi
        arm-linux-gnueabi-ar crs "$dest" "${pack_files[@]}"
    )
}

has_sqlite3_syms() {
    local obj="$1"
    # Note: `nm` exits non-zero on .rlib archives containing non-ELF `lib.rmeta`,
    # and early `exit` in awk would trigger SIGPIPE under `set -o pipefail`.
    # Capture stdout cleanly first and scan every line without early pipe close.
    local syms
    syms="$(arm-linux-gnueabi-nm "$obj" 2>/dev/null || true)"
    printf '%s\n' "$syms" | awk '$NF ~ /^sqlite3_/ { found=1 } END { exit !found }'
}

if [ -s "$SYMS_FILE" ]; then
    sort -u "$SYMS_FILE" -o "$SYMS_FILE"
    COUNT="$(wc -l < "$SYMS_FILE")"
    echo "[LINKER WRAPPER] Redefining $COUNT sqlite3_* symbols into isolated copies..."

    idx=0
    for obj in "${OBJECTS[@]}"; do
        # Only copy & rewrite inputs that define or reference any sqlite3_* symbol
        if has_sqlite3_syms "$obj"; then
            idx=$((idx + 1))
            base="$(basename "$obj")"
            dest="$INPUTS_DIR/${idx}_${base}"
            if [[ "$obj" == *.o ]]; then
                cp "$obj" "$dest"
                arm-linux-gnueabi-objcopy --redefine-syms="$SYMS_FILE" "$dest"
            else
                redefine_archive "$obj" "$dest" "$WORK_DIR/ar_${idx}"
            fi
            REWRITTEN["$obj"]="$dest"
        fi
    done
    echo "[LINKER WRAPPER] Rewrote ${#REWRITTEN[@]} affected input(s) without mutating Cargo cache."
else
    echo "[LINKER WRAPPER] No sqlite3_* symbols detected in explicit inputs."
fi

# Build rewritten argument list (including any @response_file copies)
declare -a NEW_ARGS=()
rsp_idx=0
for arg in "$@"; do
    if [[ "$arg" == @* ]] && [ -f "${arg#@}" ]; then
        rsp_idx=$((rsp_idx + 1))
        rsp_orig="${arg#@}"
        rsp_copy="$WORK_DIR/rsp_${rsp_idx}.txt"
        : > "$rsp_copy"
        while IFS= read -r line || [ -n "$line" ]; do
            clean="${line%\"}"
            clean="${clean#\"}"
            if [ -n "${REWRITTEN["$clean"]:-}" ]; then
                if [[ "$line" == \"*\" ]]; then
                    printf '"%s"\n' "${REWRITTEN["$clean"]}" >> "$rsp_copy"
                else
                    printf '%s\n' "${REWRITTEN["$clean"]}" >> "$rsp_copy"
                fi
            else
                printf '%s\n' "$line" >> "$rsp_copy"
            fi
        done < "$rsp_orig"
        NEW_ARGS+=("@${rsp_copy}")
    elif [ -n "${REWRITTEN["$arg"]:-}" ]; then
        NEW_ARGS+=("${REWRITTEN["$arg"]}")
    else
        NEW_ARGS+=("$arg")
    fi
done

# Invoke cross GCC linker (avoid `exec` so the EXIT trap always cleans $WORK_DIR)
rc=0
arm-linux-gnueabi-gcc -Wl,--exclude-libs,ALL "${NEW_ARGS[@]}" || rc=$?
exit "$rc"
