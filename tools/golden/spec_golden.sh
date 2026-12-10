#!/usr/bin/env bash
# Records TLC's exit status and normalised `-tool` transcript for each spec fixture under
# crates/tlars-conformance/tests/specs/<case>/ into
# crates/tlars-conformance/tests/golden/specs.txt, as
# "<case>\x1f<status>\x1f<transcript with \\ and \n escaped>".
#
# A fixture is a directory holding <case>.tla (plus any module it EXTENDS) and <case>.cfg,
# unless its `args` name a -config of their own.
# An `args` file, if present, holds extra TLC arguments, one per line, inserted before
# `-config`; a `-D<prop>=<value>` among them is a JVM argument for TLC, which tlars takes on
# its own command line. The fixtures run with the corpus' own deterministic arguments, so a
# recording here and a corpus recording disagree only where the spec does.
#
# An `outputs` file lists, one per line, files the run writes, relative to the directory it
# runs in. Each is appended to the transcript as a line `== file <name>` and its exact
# contents with the run directory replaced by `<dir>`, or as `== missing <name>`.
#
# A `blocked` file marks a fixture tlars is expected to refuse rather than match; it holds
# the reason, and the recording is still made so the reason can be checked against TLC.
#
# With case names as arguments, only those fixtures are recorded and the other lines are
# kept as they are. Run inside `nix develop` from the repository root.
set -u
specs=crates/tlars-conformance/tests/specs
out=crates/tlars-conformance/tests/golden/specs.txt
mkdir -p "$(dirname "$out")"
touch "$out"
recorded=$(mktemp)
for case_dir in "$specs"/*/; do
  name=$(basename "$case_dir")
  if [ $# -gt 0 ] && [[ ! " $* " == *" $name "* ]]; then
    continue
  fi
  dir=$(mktemp -d)
  cp "$case_dir"/* "$dir"/
  rm -f "$dir/args" "$dir/blocked" "$dir/outputs"
  args=(-tool -workers 1 -fp 0 -seed 4 -lncheck final -noGenerateSpecTE -metadir "$dir/.meta")
  props=(-Dtlc2.output.MP.noTimestamps=true)
  if [ -f "$case_dir/args" ]; then
    while IFS= read -r a; do
      case "$a" in
        "") ;;
        -D*) props+=("$a") ;;
        *) args+=("$a") ;;
      esac
    done < "$case_dir/args"
  fi
  # An `args` file that names its own -config (a cfg embedded in the .tla) keeps it.
  if [[ ! " ${args[*]} " == *" -config "* ]]; then
    args+=(-config "$name.cfg")
  fi
  args+=("$name.tla")
  # LC_ALL as `tlars_conformance::RECORDING_LOCALE`: the JVM's strerror text follows it.
  stdout=$(cd "$dir" && LC_ALL=C.UTF-8 java -XX:+UseSerialGC -XX:TieredStopAtLevel=1 -XX:-UsePerfData -Xmx1g -Xss2m \
             "${props[@]}" -cp "$TLA2TOOLS_JAR" tlc2.TLC "${args[@]}" 2>/dev/null)
  status=$?
  # The normalisation the test applies to tlars' output, so both sides are compared the
  # same way: `cargo run -p xtask -- normalize-transcript <directory>` reads stdin.
  transcript=$(printf '%s' "$stdout" | cargo run -q -p xtask -- normalize-transcript "$dir")
  escaped=$(printf '%s' "$transcript" | sed 's/\\/\\\\/g' | awk 'BEGIN{ORS="\\n"} {print}')
  if [ -f "$case_dir/outputs" ]; then
    while IFS= read -r f; do
      [ -z "$f" ] && continue
      if [ -f "$dir/$f" ]; then
        # The `x` keeps trailing newlines, which command substitution would strip.
        # The trace-exploration spec ends with the wall-clock time it was written at.
        content=$(sed -E 's/^(\\\* Generated on ).*$/\1<date>/' "$dir/$f"; printf x)
        content=${content%x}
        content=${content//"$dir"/<dir>}
        content=${content//\\/\\\\}
        content=${content//$'\n'/\\n}
        escaped+="== file $f\\n$content"
      else
        escaped+="== missing $f"
      fi
      escaped+="\\n"
    done < "$case_dir/outputs"
  fi
  printf '%s\x1f%s\x1f%s\n' "$name" "$status" "$escaped" >> "$recorded"
  rm -rf "$dir"
done
# Keep the other fixtures' lines, in their order, and replace or append the recorded ones.
awk -F '\x1f' 'NR == FNR { fresh[$1] = $0; order[++n] = $1; next }
               ($1 in fresh) { print fresh[$1]; done[$1] = 1; next }
               { print }
               END { for (i = 1; i <= n; i++) if (!(order[i] in done)) print fresh[order[i]] }' \
  "$recorded" "$out" > "$out.new"
mv "$out.new" "$out"
rm -f "$recorded"
echo "recorded $(grep -c '' "$out") fixtures into $out"
