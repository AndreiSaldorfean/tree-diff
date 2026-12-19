# tree-diff suite report

Written by `cargo test --release --test suite`. Do not edit by hand.

Suite: `365e898`

**66 of 72 cases pass.**

| case | rules | result |
|---|---|---|
| c/01-function-to-other-file A function moves to another file | M1, M3 | pass |
| c/02-function-to-new-file A function moves to a new file | M1 | pass |
| c/03-function-down-within-file A function moves down its file | M2 | pass |
| c/04-two-functions-swapped Two functions swap places | M2 | pass |
| c/05-moved-and-modified A function moves and gains a line | M1, M4 | pass |
| c/06-block-within-function An if-block moves within its function | M2, M5 | pass |
| c/07-extract-helper Code extracted into a helper | M5, F1 | pass |
| c/08-prototypes-to-header Prototypes move to a header | M6 | pass |
| c/09-struct-to-new-header A struct moves to a new header | M1 | pass |
| c/10-macros-to-header #defines move to a header | M6 | pass |
| [c/11-switch-case-within-switch A case moves within its switch](#c11-switch-case-within-switch) | M2, M5 | **fail** (2) · known |
| c/12-single-long-line One long line moves | M2 | pass |
| c/13-functions-sorted Functions sorted by name | M2 | pass |
| c/14-moved-with-other-edits A move next to an unrelated edit | M1, C1 | pass |
| c/15-part-of-function-to-other-file A loop moves into a new function in another file | M5, F1 | pass |
| c/16-rename-and-move-out A file is renamed and a function leaves it | M1, M10, R2 | pass |
| c/17-moved-into-ifdef A function moves into an #ifdef | M1, M4 | pass |
| [c/18-to-header-as-static-inline A function moves to a header as static inline](#c18-to-header-as-static-inline) | M1, M3, M4 | **fail** (2) · known |
| c/19-no-move-reindented Code wrapped in an if block | M8 | pass |
| c/20-no-move-copied A function is copied | M7 | pass |
| [c/21-no-move-lookalike A function replaced by a lookalike elsewhere](#c21-no-move-lookalike) | M9 | **fail** (3) · known |
| c/22-no-move-repeated-lines A switch gains a case | M9 | pass |
| c/23-split-into-two-files A file split in three | M1, M10 | pass |
| c/24-two-files-merged Two files merged into one | M1, M10 | pass |
| c/25-moved-with-rename A function moves and renames a variable | M1, M4 | pass |
| c/26-moved-with-doc-comment A function moves with its doc comment | M1, M3 | pass |
| c/27-two-functions-moved-together Two neighbouring functions move together | M1 | pass |
| c/28-function-up-within-file A function moves up its file | M2 | pass |
| c/29-table-to-other-file A lookup table moves to another file | M6 | pass |
| c/30-enum-to-header An enum moves to a header | M1 | pass |
| c/31-typedef-to-header A typedef struct moves to a header | M1 | pass |
| [c/32-loop-into-other-function A loop moves into the next function](#c32-loop-into-other-function) | M5 | **fail** (5) · known |
| c/33-moved-with-several-edits A function moves and is edited in three places | M1, M4 | pass |
| c/34-inline-function-between-headers A static inline function moves between headers | M1 | pass |
| c/35-move-next-to-an-edit A function moves down past an edited one | M2, C1 | pass |
| c/36-tiny-function-moved A four-line function moves | M1 | pass |
| c/37-one-of-seven-moves One of seven functions moves to the end | M2 | pass |
| c/38-globals-to-other-file Four globals move to another file | M6 | pass |
| c/39-moved-out-of-ifdef A function moves out of an #ifdef | M1, M3 | pass |
| c/40-moved-between-directories A function moves to a file in another folder | M1 | pass |
| c/41-copied-then-original-edited A function is copied, then the original edited | M7, C1, C5 | pass |
| c/42-twin-function-deleted One of two twin functions is deleted | M9, C5 | pass |
| c/43-file-reindented A file goes from tabs to spaces | M8, C2 | pass |
| [c/44-moved-and-renamed A function moves and is renamed](#c44-moved-and-renamed) | R3, M1 | **fail** (2) · known |
| c/45-file-renamed A file is renamed, nothing else | R2 | pass |
| c/46-file-renamed-and-edited A file is renamed and one function edited | R2, C1 | pass |
| c/47-function-renamed A function is renamed in place | R1 | pass |
| c/48-function-renamed-and-edited A function is renamed and edited | R1, C1 | pass |
| c/49-struct-renamed A struct is renamed | R1 | pass |
| c/50-one-line-edited One line of one function changes | C1 | pass |
| c/51-spaces-inside-lines Spaces change inside two lines | C2 | pass |
| c/52-comments-only Only comments change | C3 | pass |
| c/53-call-reflowed A long call is split over three lines | C4 | pass |
| c/54-function-added A function is added | C5 | pass |
| c/55-function-deleted A function is deleted | C5 | pass |
| c/56-parameter-added A function gains a parameter | C6 | pass |
| c/57-made-static A function becomes static | C6 | pass |
| c/58-macro-changed A #define's value changes | C7 | pass |
| c/59-include-added An #include is added | C7 | pass |
| c/60-struct-field-added A struct gains a field | C1 | pass |
| c/61-enum-value-added An enum gains a value | C1 | pass |
| c/62-blank-lines-added Blank lines are added between functions | C1, C2 | pass |
| c/63-brace-on-own-line A brace moves to its own line | C4 | pass |
| c/64-helper-inlined A helper is inlined into its caller | M5, F2 | pass |
| [c/65-two-helpers-extracted Two parts of a function become helpers in another file](#c65-two-helpers-extracted) | M4, M5, F1 | **fail** (3) · known |
| c/66-multiline-macro-to-header A multi-line macro moves to a header | M6 | pass |
| c/67-preprocessor-block-moved An #if/#else block moves to a header | M6 | pass |
| c/68-functions-swap-files Two functions swap files | M1 | pass |
| c/69-move-and-delete One function moves, another is deleted | M1, C5 | pass |
| c/70-moved-to-top-of-other-file A function moves to the top of another file | M1 | pass |
| c/71-prototype-and-definition-move A function and its prototype move together | M1, M6 | pass |
| c/72-long-function-moved A 43-line state machine moves | M1, M9 | pass |

## Failures

### c11-switch-case-within-switch

**A case moves within its switch** · rules M2, M5 · [case](https://github.com/AndreiSaldorfean/tree-diff-test-suite/tree/main/cases/c/11-switch-case-within-switch)

Problems:

- M: not shown as moved (new side): svc.c:14
- M: not shown as moved (old side): svc.c:21

Expected:

```
move svc.c:19-21 -> svc.c:12-14
or
move svc.c:12-18 -> svc.c:15-21
```

tree-diff showed:

```
move svc.c:19-20 -> svc.c:12-13
file modified svc.c
change modified handle
fragment moved-block handle -> handle
```

### c18-to-header-as-static-inline

**A function moves to a header as static inline** · rules M1, M3, M4 · [case](https://github.com/AndreiSaldorfean/tree-diff-test-suite/tree/main/cases/c/18-to-header-as-static-inline)

Problems:

- M: not shown as moved (new side): crc.h:5-6
- M: not shown as moved (old side): link.c:5-6

Expected:

```
move link.c:5-17 -> crc.h:5-17
```

tree-diff showed:

```
move link.c:7-17 -> crc.h:7-17
file added crc.h
file modified link.c
change moved crc16_update  (modified, comments)
change toplevel crc.h  (added)
change toplevel link.c  (modified)
```

### c21-no-move-lookalike

**A function replaced by a lookalike elsewhere** · rules M9 · [case](https://github.com/AndreiSaldorfean/tree-diff-test-suite/tree/main/cases/c/21-no-move-lookalike)

Problems:

- M: links to the wrong place: move link.c:15-19 -> util.c:15-19
- M: shown as moved but didn't move (new side): util.c:15-19
- M: shown as moved but didn't move (old side): link.c:15-19

Expected:

```
none
```

tree-diff showed:

```
move link.c:15-19 -> util.c:15-19
file modified link.c
file modified util.c
change moved link_reset -> link_close  (renamed, modified)
```

### c32-loop-into-other-function

**A loop moves into the next function** · rules M5 · [case](https://github.com/AndreiSaldorfean/tree-diff-test-suite/tree/main/cases/c/32-loop-into-other-function)

Problems:

- M: links to the wrong place: move status.c:16-20 -> status.c:9-13
- M: not shown as moved (new side): status.c:14-20
- M: not shown as moved (old side): status.c:9-15
- M: shown as moved but didn't move (new side): status.c:9, status.c:11-13
- M: shown as moved but didn't move (old side): status.c:16, status.c:18-20

Expected:

```
move status.c:9-15 -> status.c:14-20
```

tree-diff showed:

```
move status.c:16-20 -> status.c:9-13
file modified status.c
change modified read_status
change modified count_codes
fragment moved-block read_status -> count_codes
```

### c44-moved-and-renamed

**A function moves and is renamed** · rules R3, M1 · [case](https://github.com/AndreiSaldorfean/tree-diff-test-suite/tree/main/cases/c/44-moved-and-renamed)

Problems:

- M: not shown as moved (new side): util.c:8
- M: not shown as moved (old side): link.c:14

Expected:

```
move link.c:14-21 -> util.c:8-15
change renamed frame_checksum -> checksum8
```

tree-diff showed:

```
move link.c:15-21 -> util.c:9-15
file modified link.c
file modified util.c
change moved frame_checksum -> checksum8  (renamed)
```

### c65-two-helpers-extracted

**Two parts of a function become helpers in another file** · rules M4, M5, F1 · [case](https://github.com/AndreiSaldorfean/tree-diff-test-suite/tree/main/cases/c/65-two-helpers-extracted)

Problems:

- M: links to the wrong place: move response.c:10-23 -> decode.c:7-25
- M: shown as moved but didn't move (new side): decode.c:15-16, decode.c:18-19
- `fragment extracted process_response -> check_sum`: not so

Expected:

```
move response.c:10-17 -> decode.c:7-14
move response.c:18-23 -> decode.c:20-25
fragment extracted process_response -> check_sum
fragment extracted process_response -> store_value
```

tree-diff showed:

```
move response.c:10-23 -> decode.c:7-25
file added decode.c
file modified response.c
change modified process_response
change added check_sum
change added store_value  (extracted)
change toplevel decode.c  (added)
fragment extracted process_response -> store_value
```

