#!/usr/bin/env bash
# Prints the Homebrew formula for a set of release packages.
# Usage: scripts/formula.sh <version> <directory with the packages> <URL they are served from>
set -euo pipefail
version=$1 dir=$2 base=$3

source_for() {
  local file=dogwatch-$1.tar.gz sum
  sum=$(shasum -a 256 "$dir/$file")
  printf 'url "%s"\n      sha256 "%s"' "$base/$file" "${sum%% *}"
}
mac_arm=$(source_for aarch64-apple-darwin)
mac_intel=$(source_for x86_64-apple-darwin)
linux_arm=$(source_for aarch64-unknown-linux-musl)
linux_intel=$(source_for x86_64-unknown-linux-musl)

cat <<EOF
# Written by scripts/formula.sh on each release. Edit that instead.
class Dogwatch < Formula
  desc "Terminal UI for Claude Code agents, with live sessions and searchable history"
  homepage "https://github.com/AlfonsoUceda/dogwatch"
  version "$version"
  license "MIT"

  on_macos do
    on_arm do
      $mac_arm
    end
    on_intel do
      $mac_intel
    end
  end

  on_linux do
    on_arm do
      $linux_arm
    end
    on_intel do
      $linux_intel
    end
  end

  def install
    bin.install "dogwatch"
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/dogwatch --version")
  end
end
EOF
