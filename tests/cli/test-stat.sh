# fs.btrfs stat, as installed: the shared keys in the shared order and
# typed, Btrfs's own under `btrfs`, the values `create`, `mkdir` and `ln` produced,
# --text, the refusals, and an image left exactly as it was. What the
# values must be on a volume Linux wrote is tests/cli_stat_kernel.rs.
source "$(dirname "$0")/lib.sh"

img="$SANDBOX/stat.img"
mkfs.btrfs -q --text --size 128M "$img" >/dev/null 2>&1
check "mkfs.btrfs made the image" test -s "$img"
fs.btrfs "$img" mkdir /d >/dev/null 2>&1
check "mkdir /d exits 0" test $? -eq 0
fs.btrfs "$img" create /f >/dev/null 2>&1
check "create /f exits 0" test $? -eq 0
fs.btrfs "$img" ln -s f /link >/dev/null 2>&1
check "ln -s f /link exits 0" test $? -eq 0
raw=$'/raw-\xff'
fs.btrfs "$img" create "$raw" >/dev/null 2>&1
check "create a non-UTF-8 path exits 0" test $? -eq 0
sparse_copy "$img" "$SANDBOX/before.img"

shared='["path","inode","type","mode","uid","gid","nlink","size","allocated_bytes","atime","atime_nsec","mtime","mtime_nsec","ctime","ctime_nsec","btime","btime_nsec"]'
typed='(.path|type)=="string" and (.inode|type)=="number" and (.type|type)=="string"
    and (.mode|test("^[0-7]{4}$")) and (.uid|type)=="number" and (.gid|type)=="number"
    and (.nlink|type)=="number" and (.size|type)=="number" and (.allocated_bytes|type)=="number"
    and (.atime|type)=="number" and (.mtime|type)=="number" and (.ctime|type)=="number"
    and all(.atime_nsec, .mtime_nsec, .ctime_nsec, .btime, .btime_nsec; type=="number" or type=="null")
    and (.btrfs|type)=="object" and (.btrfs.flags|type)=="array"
    and all(.btrfs.subvolume, .btrfs.generation, .btrfs.transid, .btrfs.sequence; type=="number")
    and (.btrfs|has("compression")) and (.btrfs.compression == null)'

for path in / /d /f /link; do
    fs.btrfs "$img" stat "$path" >"$SANDBOX/stat.json" 2>"$SANDBOX/stat.err"
    rc=$?
    check "stat $path exits 0 ($(cat "$SANDBOX/stat.err"))" test "$rc" -eq 0
    jq_check "stat $path starts with the shared keys, in order" \
        "[keys_unsorted[]] | .[0:17] == $shared" "$SANDBOX/stat.json"
    jq_check "stat $path has every shared key typed" "$typed" "$SANDBOX/stat.json"
    jq_check "stat $path reports the path it was asked" ".path == \"$path\"" "$SANDBOX/stat.json"
done

fs.btrfs "$img" stat / >"$SANDBOX/root.json" 2>/dev/null
jq_check "stat / is the root directory, inode 256 in tree 5" '.type == "dir" and .inode == 256 and .btrfs.subvolume == 5' "$SANDBOX/root.json"
fs.btrfs "$img" stat /d >"$SANDBOX/d.json" 2>/dev/null
jq_check "stat /d is an empty directory: one link" '.type == "dir" and .nlink == 1' "$SANDBOX/d.json"
fs.btrfs "$img" stat /f >"$SANDBOX/f.json" 2>/dev/null
jq_check "stat /f is an empty file with one link" \
    '.type == "file" and .size == 0 and .nlink == 1 and .allocated_bytes == 0' "$SANDBOX/f.json"
fs.btrfs "$img" ls / >"$SANDBOX/ls.json" 2>/dev/null
check "stat /f and ls / agree on the inode and the mode" \
    test "$(jq -c '[.inode, .mode]' "$SANDBOX/f.json")" = "$(jq -c '.[] | select(.name == "f") | [.inode, .mode]' "$SANDBOX/ls.json")"

fs.btrfs "$img" stat --text /f >"$SANDBOX/f.txt" 2>/dev/null
check "stat --text /f exits 0" test $? -eq 0
check "stat --text /f prints key: value lines" grep -qx 'size: 0' "$SANDBOX/f.txt"
check "stat --text /f names the type" grep -qx 'type: file' "$SANDBOX/f.txt"

fs.btrfs "$img" stat /link >"$SANDBOX/link.json" 2>/dev/null
jq_check "stat reports the symlink, not its target" \
    '.type == "symlink" and .target == "f" and .size == 1' "$SANDBOX/link.json"
fs.btrfs "$img" stat "$raw" >"$SANDBOX/raw.json" 2>/dev/null
check "stat resolves a non-UTF-8 path" test $? -eq 0
if command -v cygpath >/dev/null 2>&1; then
    # A Windows argument is text, never raw bytes: Git Bash hands the byte FF
    # over as U+00FF, so that is the name, written and looked up.
    jq_check "stat keeps the exact path a Windows argument holds" '.path == "/raw-\u00ff" and .type == "file"' "$SANDBOX/raw.json"
else
    jq_check "stat keeps the exact path bytes" '.path_hex == "2f7261772dff" and .type == "file"' "$SANDBOX/raw.json"
fi

sparse_copy "$img" "$SANDBOX/offset.img" 1
fs.btrfs --offset 1048576 "$SANDBOX/offset.img" stat /f >"$SANDBOX/offset.json" 2>/dev/null
check "stat --offset resolves within the filesystem" test $? -eq 0
check "stat --offset reports the same metadata" cmp -s "$SANDBOX/f.json" "$SANDBOX/offset.json"

# Refusals: a structured error, nothing on stdout.
fs.btrfs "$img" stat /missing >"$SANDBOX/m.out" 2>"$SANDBOX/m.err"
check "stat of a missing path exits 1" test $? -eq 1
check "stat of a missing path prints nothing on stdout" test ! -s "$SANDBOX/m.out"
jq_check "stat of a missing path is the not_found kind" '.code == 1 and .kind == "not_found"' "$SANDBOX/m.err"
fs.btrfs "$img" stat >"$SANDBOX/u.out" 2>"$SANDBOX/u.err"
check "stat with no path is a usage error" test $? -eq 2
check "stat with no path prints nothing on stdout" test ! -s "$SANDBOX/u.out"

check "stat left the image as it was" cmp -s "$img" "$SANDBOX/before.img"

# AN ARGUMENT THAT IS NOT VALID UNICODE (#988), for every verb that takes a
# path or a name. On Windows an argument is UTF-16, and one holding an unpaired
# surrogate names nothing on the volume: it is a usage error naming it, and
# nothing is written, in the image or beside it. Elsewhere an argument is bytes
# and so is a Btrfs name, so the same surrogate's bytes are a name like any other.
bad="$SANDBOX/not-unicode.img"
sparse_copy "$SANDBOX/before.img" "$bad"
if command -v cygpath >/dev/null 2>&1; then
    # Git Bash cannot spell an unpaired surrogate, so PowerShell starts the
    # tool, with "/a" and a lone high surrogate for each @BAD@. Its stdin is empty.
    cat >"$SANDBOX/run.ps1" <<'PS1'
$ErrorActionPreference = 'Stop'
$start = [System.Diagnostics.ProcessStartInfo]::new('fs.btrfs.exe')
$start.UseShellExecute = $false
$start.RedirectStandardInput = $true
$start.RedirectStandardOutput = $true
$start.RedirectStandardError = $true
$start.StandardOutputEncoding = [System.Text.UTF8Encoding]::new($false)
$start.StandardErrorEncoding = [System.Text.UTF8Encoding]::new($false)
$out, $err, $rest = $args
foreach ($arg in $rest) {
    if ($arg -ceq '@BAD@') { $arg = '/a' + [char]0xD800 }
    $start.ArgumentList.Add($arg)
}
$tool = [System.Diagnostics.Process]::Start($start)
$tool.StandardInput.Close()
$stdout = $tool.StandardOutput.ReadToEndAsync()
$stderr = $tool.StandardError.ReadToEndAsync()
$tool.WaitForExit()
[System.IO.File]::WriteAllText($out, $stdout.Result)
[System.IO.File]::WriteAllText($err, $stderr.Result)
exit $tool.ExitCode
PS1
    mkdir "$SANDBOX/tree"
    printf 'x' >"$SANDBOX/tree/x"
    # not_unicode VERB ARGUMENT...
    not_unicode() {
        local status=0
        rm -f "$SANDBOX/b.out" "$SANDBOX/b.err"
        pwsh -NoProfile -NonInteractive -File "$SANDBOX/run.ps1" \
            "$SANDBOX/b.out" "$SANDBOX/b.err" "$bad" "$@" </dev/null || status=$?
        check "$* is a usage error, exit 2, not $status" test "$status" -eq 2
        check "$* prints nothing on stdout" test -f "$SANDBOX/b.out" -a ! -s "$SANDBOX/b.out"
        jq_check "$* names the argument and says it is not Unicode" \
            '.code == 2 and (.error | contains("/a\ufffd") and contains("not valid Unicode"))' "$SANDBOX/b.err"
    }
    not_unicode ls @BAD@
    not_unicode ls --recursive @BAD@
    not_unicode stat @BAD@
    not_unicode read @BAD@
    not_unicode export @BAD@ -
    not_unicode export @BAD@ "$SANDBOX/exported"
    not_unicode export --recursive @BAD@ "$SANDBOX/exported"
    not_unicode import "$SANDBOX/tree/x" @BAD@
    not_unicode import --recursive "$SANDBOX/tree" @BAD@
    not_unicode xattr @BAD@
    not_unicode xattr /f @BAD@
    not_unicode write @BAD@
    not_unicode write --atomic @BAD@
    not_unicode mkdir @BAD@
    not_unicode mkdir --parents @BAD@
    not_unicode create @BAD@
    not_unicode rm @BAD@
    not_unicode rmdir @BAD@
    not_unicode ln @BAD@ /new
    not_unicode ln /f @BAD@
    not_unicode ln -s @BAD@ /new
    not_unicode mv @BAD@ /new
    not_unicode mv /f @BAD@
    not_unicode truncate @BAD@ 0
    not_unicode defragment @BAD@
    not_unicode subvolume create @BAD@
    not_unicode subvolume delete @BAD@
    not_unicode subvolume snapshot / @BAD@
    not_unicode subvolume snapshot @BAD@ /new
    check "a refused export makes no file or directory" test ! -e "$SANDBOX/exported"
    check "the refused verbs left the image as it was" cmp -s "$bad" "$SANDBOX/before.img"
else
    surrogate=$'/a\xed\xa0\x80'
    fs.btrfs "$bad" create "$surrogate" >/dev/null 2>&1
    check "create a name holding a surrogate's bytes exits 0" test $? -eq 0
    fs.btrfs "$bad" stat "$surrogate" >"$SANDBOX/surrogate.json" 2>/dev/null
    jq_check "stat keeps a surrogate's exact bytes" \
        '.path_hex == "2f61eda080" and .type == "file"' "$SANDBOX/surrogate.json"
    fs.btrfs "$bad" rm "$surrogate" >/dev/null 2>&1
    check "rm a name holding a surrogate's bytes exits 0" test $? -eq 0
fi

finish
