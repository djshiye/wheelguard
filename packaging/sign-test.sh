#!/usr/bin/env bash
# Checks the part of packaging/wheelguard-sign that finds the commit of a release tag,
# without GitHub: `gh` is replaced by a stand-in that answers like the GitHub API.
#
#   packaging/sign-test.sh
#
# A repository names its commits with 40 characters (SHA-1) or with 64 (SHA-256, as
# this one does). The signer must accept both and nothing else: the first release
# could not be signed because it accepted only 40.
set -euo pipefail
cd "$(dirname "$0")"

# shellcheck disable=SC2034  # read by tag_commit, which is loaded from the signer below
REPO=example/repo
eval "$(sed -n '/^tag_commit() {$/,/^}$/p' wheelguard-sign)"
declare -F tag_commit >/dev/null || { echo "FAIL  wheelguard-sign has no tag_commit function"; exit 1; }

short=$(printf 'a%.0s' {1..40})
long=$(printf 'b%.0s' {1..64})
note=$(printf 'c%.0s' {1..64})

# Answers the two API paths tag_commit asks for: "<type> <id>", as its --jq prints.
# shellcheck disable=SC2329  # not dead code: tag_commit calls it
gh() {
    case "$2" in
        */git/ref/tags/v-short)     echo "commit $short" ;;
        */git/ref/tags/v-long)      echo "commit $long" ;;
        */git/ref/tags/v-annotated) echo "tag $note" ;;
        */git/tags/"$note")         echo "commit $long" ;;
        */git/ref/tags/v-odd)       echo "commit ${long}00" ;;
        */git/ref/tags/v-words)     echo "commit not-a-commit-id" ;;
        */git/ref/tags/v-tree)      echo "tree $long" ;;
        *) return 1 ;;
    esac
}

failed=0
expect() {   # expect TAG WANTED-OUTPUT (empty: must be refused)
    local got
    got=$(tag_commit "$1") || got=
    if [ "$got" = "$2" ]; then echo "ok    $1"; else echo "FAIL  $1: got '${got}', wanted '$2'"; failed=1; fi
}
expect v-short "$short"       # a 40-character commit id
expect v-long "$long"         # a 64-character commit id
expect v-annotated "$long"    # an annotated tag is followed to its commit
expect v-odd ""               # 66 characters: refused
expect v-words ""             # not hexadecimal: refused
expect v-tree ""              # a tag that points at something else: refused
expect v-missing ""           # no such tag: refused
exit "$failed"
