#!/usr/bin/env bash
# Use the local package database before refreshing apt's indexes.
set -euo pipefail

missing=()
for package in build-essential curl jq; do
    if ! status="$(dpkg-query -W -f='${db:Status-Status}' "$package" 2>/dev/null)" ||
        [[ "$status" != installed ]]; then
        missing+=("$package")
    fi
done

if (( ${#missing[@]} )); then
    sudo apt-get update -o APT::Update::Error-Mode=any
    sudo apt-get install -y "${missing[@]}"
fi
