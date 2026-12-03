#!/usr/bin/env bash
# Use the local package database before refreshing apt's indexes.
set -euo pipefail

installed() {
    local status
    status="$(dpkg-query -W -f='${db:Status-Status}' "$1" 2>/dev/null)" &&
        [[ "$status" == installed ]]
}

if (( $# == 0 )); then
    set -- build-essential curl jq
fi

missing=()
for package in "$@"; do
    if installed "$package"; then
        continue
    fi
    # Some runner images install the compiler and headers individually.
    if [[ "$package" == build-essential ]] &&
        installed gcc && installed g++ && installed make && installed libc6-dev; then
        continue
    fi
    missing+=("$package")
done

if (( ${#missing[@]} )); then
    # One unreachable mirror is not a failed job. The install decides: it fails
    # when a needed package cannot be had from the sources that answered.
    sudo apt-get -o Acquire::Retries=3 update ||
        echo "::warning::apt-get update failed; installing from the sources that answered" >&2
    sudo apt-get -o Acquire::Retries=3 install -y --no-install-recommends "${missing[@]}"
fi
