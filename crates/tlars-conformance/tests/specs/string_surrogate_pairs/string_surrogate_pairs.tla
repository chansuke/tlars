---- MODULE string_surrogate_pairs ----
\* Characters outside the Basic Multilingual Plane are two UTF-16 units in TLC: 😀
EXTENDS Naturals, Sequences, TLC
CONSTANTS C, Set
VARIABLES s, n
ASSUME Named == "😀" # "😁"
Strings == {"😀", "😁", "a\"🚀\\é\n", "𠮷野家"}
Init == /\ s \in Strings \cup Set \cup {C}
        /\ n = Len(s)
        /\ PrintT(<<s, n, s \o "😁", SubSeq("a😀b", 2, 3), "😀" = "😁", ToString(s)>>)
Next == n < 9 /\ n' = n + 1 /\ s' = (s \o "🚀")
Short == n < 7 \/ Assert(FALSE, "too long: 😀")
====
