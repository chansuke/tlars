---- MODULE dfid_next_error_continue ----
\* Under -continue the error is recorded again by the worker's own catch, which prints it as a
\* general error after the trace.
EXTENDS Naturals
VARIABLE x
Init == x = 0
Next == x' = 1 \div x
====
