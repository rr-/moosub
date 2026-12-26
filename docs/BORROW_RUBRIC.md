# Borrow-pattern rubric

After each porting round a critic reads the round's new code and scores
it here. Scores go in `docs/critic/<round>.md`; findings that are fixed
get the commit that fixed them.

## Scored dimensions (0-10 each)

1. **Ownership design.** Does each value have one obvious owner? Are
   shared-ownership types (`Rc`, `Arc`, `RefCell`, `Mutex`) used only
   where sharing is real, not to dodge the borrow checker?
2. **Borrowing at API boundaries.** Functions take `&str`, `&[T]`,
   `&T` or `impl AsRef` when they only read; take ownership only when
   they keep the value. Returns borrow from `self` where the lifetime
   allows instead of cloning.
3. **Clones and allocations.** No `.clone()`, `.to_string()`,
   `.to_owned()` or `collect()` that exists only to satisfy the borrow
   checker. `Cow` where data is usually borrowed and sometimes changed.
4. **Lifetimes.** Explicit lifetimes only where elision can't express
   the relationship; no `'static` bounds forced onto data that isn't.
   No self-referential workarounds.
5. **Mutation shape.** `&mut` scopes are short and local; no interior
   mutability where a `&mut self` method would do. Index-based handles
   (ids into a `Vec`/arena) where a graph would need `Rc<RefCell>`.
6. **Idiom.** Iterators over index loops, `Option`/`Result`
   combinators, no `unwrap` outside tests unless an invariant is
   documented next to it.

## Report format

```
# Round <name>, <date>, at <commit>

| file | own | api | clone | life | mut | idiom | notes |
|------|-----|-----|-------|------|-----|-------|-------|

Overall: <mean>/10

## Findings (most costly first)
- `path:line`: what, why it matters, the fix
```

A round passes at an overall mean of 8 or more with no finding the
critic marks as blocking. Below that, the porter fixes the findings
before the next round starts, and the critic rescores.
