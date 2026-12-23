#!/usr/bin/env bash
# What the LGPL asks of a file with glibc inside (NOTICE), taken from the
# Ubuntu or Debian package that scripts/build-linux.sh linked:
#
#     scripts/glibc-terms.sh <archive-dir> <source-dir>
#
# puts the licence and glibc's copyright notices into <archive-dir>, and
# glibc's source, as the distribution built it, into <source-dir>. Needs
# the package lists of the source packages (`deb-src`).
set -euo pipefail
archive_dir="$(realpath "$1")"
source_dir="$(realpath "$2")"

version="$(dpkg-query --show --showformat='${source:Version}' libc6-dev)"
install -m 644 /usr/share/common-licenses/LGPL-2.1 "${archive_dir}/LGPL-2.1.txt"
{
  echo "This binary contains glibc ${version}, linked statically. Its notices:"
  echo
  cat /usr/share/doc/libc6-dev/copyright
} > "${archive_dir}/GLIBC-COPYRIGHT.txt"

scratch="$(mktemp -d)"
trap 'rm -r "$scratch"' EXIT
name="glibc-${version}-source"
mkdir "${scratch}/${name}"
(cd "${scratch}/${name}" && apt-get source --download-only "glibc=${version}")
# The same bytes whichever machine packs it.
tar --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner --mode='u=rwX,go=rX' \
  --directory "${scratch}/${name}" -cf "${source_dir}/${name}.tar" .
echo "glibc ${version}: terms in ${archive_dir}, source in ${source_dir}/${name}.tar"
