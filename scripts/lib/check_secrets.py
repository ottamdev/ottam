"""Refuse added lines and paths that look like credentials.

Scans only what a change adds, so history and unchanged files cost nothing.
Rules are high-confidence token formats and key-file names; there is no
entropy guess, so a match is worth stopping for. Reports name the path, line,
and rule, never the matched text, so the secret does not reach a log.

A line that must hold a matching fake carries the marker `secret-scan: allow`.
The marker counts only in test files, under a directory in TEST_DIRECTORIES,
so it cannot wave a real token through product code or config. Paths are never
allowed by marker; change PATH_RULES.

Binary files are read as text, so a token stored as ASCII is found anywhere;
UTF-16 text interleaves NULs that the content rules do not match.
"""
import re
import subprocess
import sys

ALLOW_MARKER = "secret-scan: allow"
TEST_DIRECTORIES = {"tests", "Tests", "fixtures", "Fixtures", "testdata"}

CONTENT_RULES = [
    ("private key block", re.compile(r"-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY(?: BLOCK)?-----")),
    ("AWS access key ID", re.compile(r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b")),
    ("GitHub token", re.compile(r"\bgh[pousr]_[A-Za-z0-9]{36,}\b")),
    ("GitHub fine-grained token", re.compile(r"\bgithub_pat_[A-Za-z0-9_]{60,}\b")),
    ("Anthropic API key", re.compile(r"\bsk-ant-[A-Za-z0-9_-]{20,}")),
    ("OpenAI API key", re.compile(r"\bsk-(?:proj|svcacct|admin)-[A-Za-z0-9_-]{20,}|\bsk-[A-Za-z0-9_-]*T3BlbkFJ")),
    ("Google API key", re.compile(r"\bAIza[0-9A-Za-z_-]{35}\b")),
    ("Slack token", re.compile(r"\bxox[abposr]-[A-Za-z0-9-]{10,}")),
    ("Slack webhook", re.compile(r"hooks\.slack\.com/services/T[A-Z0-9]+/B[A-Z0-9]+/[A-Za-z0-9]+")),
    ("Stripe live key", re.compile(r"\b[rs]k_live_[0-9A-Za-z]{20,}")),
    ("npm token", re.compile(r"\bnpm_[A-Za-z0-9]{36}\b")),
]

# Matched against the final path component, ignoring case: a case-insensitive
# filesystem ignores `KEY.P12` through `*.p12`, so a force-add must not pass.
PATH_RULES = [
    ("environment file", re.compile(r"^\.env(?:\.(?!example$|sample$|template$)[^/]*)?$", re.I)),
    ("key or certificate bundle", re.compile(r"\.(?:pem|key|p8|p12|pfx|keystore|jks)$", re.I)),
    ("SSH private key", re.compile(r"^id_(?:rsa|dsa|ecdsa|ed25519)$", re.I)),
    ("credentials file", re.compile(r"^(?:\.netrc|\.npmrc|\.pypirc|\.?credentials\.json)$", re.I)),
]

HUNK = re.compile(r"^@@ -\d+(?:,(\d+))? \+(\d+)(?:,(\d+))? @@")

# Pin every setting that changes diff headers or content, whatever the user's
# git config or the repository's attributes say: prefixes, path quoting,
# relative paths, textconv, and `-diff`, which `--text` overrides.
GIT = ["git", "-c", "core.quotePath=false", "-c", "diff.noprefix=false",
       "-c", "diff.mnemonicPrefix=false", "-c", "diff.relative=false"]
OPTIONS = ["--no-color", "--no-ext-diff", "--no-textconv", "--no-renames",
           "--diff-filter=AMT"]

ESCAPES = {"a": 7, "b": 8, "t": 9, "n": 10, "v": 11, "f": 12, "r": 13, '"': 34, "\\": 92}


def usage():
    sys.stderr.write("usage: check-secrets.sh --staged | check-secrets.sh BASE HEAD\n")
    sys.exit(2)


def changes(argv):
    """The git command prefix that lists what this run must scan.

    A range is read commit by commit, so a token one commit adds and a later
    one removes is still found: it reached the remote all the same. A merge
    shows only what its resolution added beyond the automatic merge."""
    if argv == ["--staged"]:
        return ["diff", "--cached"] + OPTIONS
    if len(argv) == 2 and not argv[0].startswith("-") and not argv[1].startswith("-"):
        return (["log", "--format=commit %h", "--diff-merges=remerge", "--no-show-signature"]
                + OPTIONS + ["{}..{}".format(argv[0], argv[1])])
    usage()


def git(args):
    result = subprocess.run(GIT + args, stdout=subprocess.PIPE)
    if result.returncode != 0:
        sys.exit(result.returncode)
    return result.stdout.decode("utf-8", "replace")


def unquote(name):
    """Undo git's C-style quoting of a path that holds `"`, `\\`, or controls."""
    if not (len(name) >= 2 and name[0] == '"' and name[-1] == '"'):
        return name
    body = name[1:-1].encode("utf-8")
    out = bytearray()
    i = 0
    while i < len(body):
        byte = body[i]
        if byte == 92 and i + 1 < len(body):
            following = chr(body[i + 1])
            if following in "0123" and i + 3 < len(body):
                out.append(int(body[i + 1:i + 4].decode("ascii"), 8))
                i += 4
                continue
            out.append(ESCAPES.get(following, body[i + 1]))
            i += 2
            continue
        out.append(byte)
        i += 1
    return out.decode("utf-8", "replace")


def scan_paths(names):
    findings = []
    for path in names.split("\0"):
        if not path:
            continue
        name = path.rsplit("/", 1)[-1]
        for rule, pattern in PATH_RULES:
            if pattern.search(name):
                findings.append("{}: {}".format(path, rule))
    return findings


def scan(diff):
    """Scan added lines. Headers are read only between `diff --git` and the
    first hunk, and a hunk ends when its line counts run out, so an added
    line that itself reads like a header is still scanned as content."""
    findings = []
    commit = ""
    path = None
    allowable = False
    in_header = False
    old_left = new_left = 0
    line_number = 0
    for raw in diff.split("\n"):
        if old_left or new_left:
            if raw.startswith("+"):
                new_left -= 1
                text = raw[1:]
                if path is not None and not (allowable and ALLOW_MARKER in text):
                    for rule, pattern in CONTENT_RULES:
                        if pattern.search(text):
                            findings.append("{}{}:{}: {}".format(commit, path, line_number, rule))
                line_number += 1
            elif raw.startswith("-"):
                old_left -= 1
            elif raw.startswith(" "):
                old_left -= 1
                new_left -= 1
                line_number += 1
            # "\ No newline at end of file" takes no count.
            continue
        if raw.startswith("commit "):
            commit = raw[7:] + " "
            in_header = False
            path = None
            continue
        if raw.startswith("diff --git "):
            in_header = True
            path = None
            allowable = False
            continue
        if in_header and raw.startswith("+++ "):
            # Git ends the header with a tab when the path holds a space; a
            # literal tab in a path is always quoted, so dropping it is safe.
            target = unquote(raw[4:].rstrip("\t"))
            path = target[2:] if target.startswith("b/") else None
            allowable = path is not None and bool(TEST_DIRECTORIES.intersection(path.split("/")[:-1]))
            continue
        hunk = HUNK.match(raw)
        if hunk:
            in_header = False
            old_left = int(hunk.group(1)) if hunk.group(1) is not None else 1
            line_number = int(hunk.group(2))
            new_left = int(hunk.group(3)) if hunk.group(3) is not None else 1
    return findings


def main(argv):
    command = changes(argv)
    names = ["--name-only", "-z"] + (["--format="] if command[0] == "log" else [])
    findings = scan_paths(git(command + names))
    findings += scan(git(command + ["-p", "-U0", "--text", "--src-prefix=a/", "--dst-prefix=b/"]))
    # A range can add the same path or line in several commits.
    findings = list(dict.fromkeys(findings))
    if not findings:
        return 0
    sys.stderr.write("check-secrets: this change adds what looks like a secret.\n")
    for finding in findings:
        sys.stderr.write("  {}\n".format(finding))
    sys.stderr.write(
        "Remove it and keep it out of the repository (Keychain, a gitignored\n"
        "file, or a CI secret). If it was ever pushed, rotate it first. A test\n"
        "fake in a tests or fixtures directory may carry the marker\n"
        "'" + ALLOW_MARKER + "' on its line.\n")
    return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
