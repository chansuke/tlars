---- MODULE possible_module_not_loaded ----
EXTENDS Naturals
VARIABLE x
\* `_Possible` needs the module TLC, but it is loaded after the cfg's `<-` are resolved, so
\* PrintT is no definition the cfg can name.
Init == x = 0
Next == x' = x
P == x = 0
Q == x = 1
====
