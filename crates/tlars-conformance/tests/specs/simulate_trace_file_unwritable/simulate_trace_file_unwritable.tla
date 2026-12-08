---- MODULE simulate_trace_file_unwritable ----
\* `file=` names a directory that does not exist: `FileUtil.newBFOS` prints that it cannot
\* write the trace module, and the `FileNotFoundException` ends the worker with the
\* behaviour it had just finished.
EXTENDS Naturals
VARIABLE x
Init == x = 0
Next == x' = (x + 1) % 3
====
