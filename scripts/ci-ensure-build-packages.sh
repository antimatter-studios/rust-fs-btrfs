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
    sudo apt-get update -o APT::Update::Error-Mode=any
    sudo apt-get install -y "${missing[@]}"
fi
