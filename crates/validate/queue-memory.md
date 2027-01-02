# Peak memory of the DOCX ownership traversal queue

Measured 2026-12-16 on x86-64 Linux with Rust 1.100.1 for #10801.

The largest queue in the single-source probe held **199,981 pending entries**.
On this build the vector reserved 262,144 slots, or **4 MiB**. The existing
step and relationship limits bound the number of entries, so the queue does
not need an additional cap for these inputs.

## Reproduce the measurement

```sh
cargo test -p wordcraft-validate --lib single_source_queue_peaks -- --nocapture
```

The test constructs the graph in memory after loading a minimal package. It
observes the actual traversal in [ownership.rs](src/ownership.rs) at queue
creation and after each push. The queue borrows part names. Each slot holds
one `&str` (16 bytes on this target), regardless of the path length.

| Shape | Edges | Peak live entries | Peak capacity in slots | Reserved bytes | Step budget exhausted |
| --- | ---: | ---: | ---: | ---: | --- |
| Root with distinct leaves | 16,384 | 16,384 | 16,384 | 262,144 | No |
| Chain | 4,096 | 1 | 1 | 16 | No |
| Five hubs, last one short by one edge | 99,999 | 99,995 | 131,072 | 2,097,152 | No |
| Five full hubs | 100,000 | 99,996 | 131,072 | 2,097,152 | Yes |
| Ten full hubs | 200,000 | 199,981 | 262,144 | 4,194,304 | Yes |

Reserved bytes are `capacity() × size_of::<&str>()`. Growth policy can vary
with the toolchain. The probe excludes the vector header, allocator metadata,
transient reallocations, graph indexes, visited sets, input storage and other
process memory. Tests assert the live counts and budget outcomes only.

## Why the peak is bounded

The queue starts with one root. After `p` successful pops and `e` examined
relationships, at most `1 + e - p` entries are pending. Each pop and each
examined relationship costs one step. A relationship contributes at most one
push, including when many relationships point to the same part. The per-part
relationship limit is 20,000 and the shared traversal budget is 200,000 steps.

For a nonempty walk the pending count is therefore at most
`1 - p + min(20,000 × p, 200,000 - p)`. This increases through nine pops
and decreases from ten onward. At ten pops it reaches 199,981. The bound
also covers a queue abandoned midway through scanning a relationship part.
Owners run sequentially and share the remaining steps.

The hub fixture reaches the bound by making the last edge lead to the next
hub. The stack pops that hub first. All other edges lead to one shared leaf,
so repeated targets stay pending until popped. With enough steps, a graph
where every edge enqueues a target takes `1 + 2 × edges` steps. That explains
why the two five-hub cases fall on opposite sides of the limit.
