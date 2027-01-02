---- MODULE string_surrogate_lexical_error ----
\* The lexical error names one UTF-16 unit, the first half of the pair.
VARIABLE x
Init == x = 😀
Next == UNCHANGED x
====
