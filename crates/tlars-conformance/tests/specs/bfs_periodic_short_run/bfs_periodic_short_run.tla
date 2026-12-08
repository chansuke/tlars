---- MODULE bfs_periodic_short_run ----
\* Model checking evaluates `_PERIODIC` in `doPeriodicWork`, which the main thread first
\* calls after three seconds; a search that ends sooner never evaluates it.
EXTENDS Naturals
VARIABLE x
Init == x = 0
Next == x' = (x + 1) % 3
Never == 1 > 2
====
