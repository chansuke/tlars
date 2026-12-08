#!/usr/bin/env bash
# Records the files TLC's simulator writes besides its output (the `stats=` action flow
# graph `<root>_actions.dot`, the `file=` trace modules) for each fixture under
# crates/tlars-check/tests/sim_files/<case>/ into
# crates/tlars-check/tests/golden/sim_files/<case>/, one file per file TLC wrote.
#
# A fixture is a directory holding <case>.tla, <case>.cfg and an `args` file with the TLC
# arguments, one per line, inserted before `-config`. The fixtures run with the corpus'
# deterministic arguments.
#
# Run inside `nix develop` from the repository root.
set -u
specs=crates/tlars-check/tests/sim_files
golden=crates/tlars-check/tests/golden/sim_files
for case_dir in "$specs"/*/; do
  name=$(basename "$case_dir")
  dir=$(mktemp -d)
  cp "$case_dir/$name.tla" "$case_dir/$name.cfg" "$dir"/
  args=(-tool -workers 1 -fp 0 -seed 4 -lncheck final -noGenerateSpecTE -metadir "$dir/.meta")
  while IFS= read -r a; do
    [ -n "$a" ] && args+=("$a")
  done < "$case_dir/args"
  args+=(-config "$name.cfg" "$name.tla")
  (cd "$dir" && LC_ALL=C.UTF-8 java -XX:+UseSerialGC -XX:TieredStopAtLevel=1 -XX:-UsePerfData -Xmx1g -Xss2m \
     -cp "$TLA2TOOLS_JAR" tlc2.TLC "${args[@]}" > /dev/null 2>&1)
  rm -rf "${golden:?}/$name"
  mkdir -p "$golden/$name"
  # Everything TLC left in the directory that the fixture did not bring.
  find "$dir" -maxdepth 1 -type f ! -name "$name.tla" ! -name "$name.cfg" -exec cp {} "$golden/$name/" \;
  echo "$name: $(ls "$golden/$name" | tr '\n' ' ')"
  rm -rf "$dir"
done
