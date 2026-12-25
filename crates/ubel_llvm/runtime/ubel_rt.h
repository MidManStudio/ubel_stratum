/* crates/ubel_llvm/runtime/ubel_rt.h
 *
 * Stage 0 runtime for the Ubel LLVM proof of concept.
 *
 * Three allocation strategies, one per Ubel memory tier:
 *   HIGH -> ubel_gc_*     non-moving, stop-the-world mark-sweep GC
 *   MID  -> ubel_arena_*  bump-pointer arenas (fast path is inlined in the IR)
 *   LOW  -> malloc/free   called directly from the IR, no wrapper at all
 *
 * This is measurement scaffolding, not the final runtime. See README.md for
 * exactly what it does and does not model.
 */
#ifndef UBEL_RT_H
#define UBEL_RT_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

uint64_t ubel_now_ns(void);

/* ----------------------------------------------- support for emitted programs --- */

/* What `println` / `print` lower to (Stage 1B). Output goes to stdout in the same
 * format the interpreter uses: integers in decimal, bools as true / false. */
void ubel_print_i64(int64_t v);
void ubel_print_u64(uint64_t v);
void ubel_print_bool(int32_t b);
void ubel_print_f64(double v);
void ubel_print_f32(float v);
void ubel_print_str(const char *s, int64_t len);
void ubel_print_nl(void);
int32_t ubel_str_eq(const void *a, const void *b);
int32_t ubel_str_cmp(const void *a, const void *b);
int32_t ubel_str_contains(const void *s, const void *t);
int32_t ubel_str_starts_with(const void *s, const void *t);
int32_t ubel_str_ends_with(const void *s, const void *t);
/* String-building methods: the result is allocated in `arena` (a ubel_arena *) when it is not NULL, else in the GC heap. */
void *ubel_str_to_upper(const void *s, void *arena);
void *ubel_str_to_lower(const void *s, void *arena);
void *ubel_str_trim(const void *s, void *arena);
void *ubel_str_trim_start(const void *s, void *arena);
void *ubel_str_trim_end(const void *s, void *arena);
void *ubel_str_replace(const void *s, const void *from, const void *to, void *arena);
int64_t ubel_i64_len(int64_t v);
int64_t ubel_u64_len(uint64_t v);
int64_t ubel_f64_len(double v);
void ubel_f64_write(char *dst, double v);
int64_t ubel_f32_len(float v);
void ubel_f32_write(char *dst, float v);
void ubel_u64_write(char *dst, uint64_t v);
void ubel_panic(const char *s, int64_t len);
void ubel_i64_write(char *dst, int64_t v);
void ubel_put(char *dst, const char *src, int64_t n);

/* Runtime errors the interpreter would report; here they print to stderr and exit(1). */
void ubel_trap_div_zero(void);

/* Lists (M3a). A list is a GC object { len, cap, data }; `data` is a separate GC array of `cap` elements. The
 * emitter declares the same layout (%ubel.list) and inlines the length read, the bounds check and the element
 * stores; only creating a list and growing its array, which allocate, are calls. */
typedef struct {
    int64_t len;
    int64_t cap;
    void *data;
} ubel_list;
ubel_list *ubel_list_new(void);
void ubel_list_grow(ubel_list *l, uint64_t elem_size, uint64_t elem_ptrmask);
void *ubel_list_snapshot(ubel_list *l, uint64_t elem_size, uint64_t elem_ptrmask);
void ubel_trap_index(int64_t index, int64_t len);
void ubel_trap_no_return(void);

/* Number of arenas created and not yet destroyed. A correct program ends with 0. */
uint64_t ubel_arena_live(void);
uint64_t ubel_arena_big_reuses(void); /* how many big arena chunks were served from the cache of kept chunks (a test and statistics hook) */

/* ---------------------------------------------------------------- LOW --- */
/* The block a `Unique<T>` owns (D32). The emitter frees it at every exit of the owner's scope. */
void *ubel_unique_new(uint64_t size);
void ubel_unique_free(void *block); /* NULL is allowed: a drop whose flag is clear passes it */
uint64_t ubel_unique_live(void);    /* blocks not yet freed; a correct program ends with 0 */
void ubel_trap_unique_moved(void);

/* ---------------------------------------------------------------- HIGH --- */

/* Pointer-width note: the collector works in pointer-sized words (4 bytes on
 * 32-bit targets, 8 on 64-bit). `ptrmask` bit i refers to pointer-word i, and
 * the mask is 64 bits wide, so the largest object a single mask can describe is
 * 64 pointer-words: 512 bytes on 64-bit, 256 bytes on 32-bit. A bigger object that
 * holds pointers is allocated with ubel_gc_alloc_array, which repeats a per-element
 * mask; a bigger object without pointers (a string) needs no mask at all.
 *
 * Objects up to UBEL_GC_MAX_CLASS bytes live in size-class spans. Larger ones take a run
 * of whole 32 KiB spans each (a "large" object); the only limit is the heap size. */
#define UBEL_GC_MAX_SMALL (64u * (unsigned)sizeof(void *))
#define UBEL_GC_MAX_CLASS (32u * 1024u)

typedef struct {
    uint64_t collections;
    uint64_t alloc_count;
    uint64_t alloc_bytes;       /* rounded up to the size class */
    uint64_t mark_ns;           /* root scan + mark, summed over collections */
    uint64_t sweep_ns;
    uint64_t max_pause_ns;      /* stop-the-world: whole collection */
    uint64_t peak_heap_bytes;   /* spans handed out x span size */
    uint64_t live_bytes_last;   /* live bytes found by the last collection */
    uint64_t large_allocs;      /* objects above UBEL_GC_MAX_CLASS (counted in alloc_count too) */
    uint64_t large_bytes;       /* their size rounded up to whole spans (in alloc_bytes too) */
} ubel_gc_stats;

/* Call once, early, from the outermost frame that can hold GC pointers.
 * `stack_base` is the high end of the stack region to scan, typically
 * __builtin_frame_address(0) taken in main(). */
void  ubel_gc_init(void *stack_base);

/* Allocate `size` bytes, zeroed. Bit i of `ptrmask` says pointer-word i of the object
 * (offset i * sizeof(void*)) holds a pointer. A compiler derives the mask from the target's
 * data layout. With a non-zero mask `size` must be <= UBEL_GC_MAX_SMALL (the call aborts
 * otherwise); with mask 0 it can be anything the heap can hold. Interior pointers keep an
 * object alive; for a large object a pointer one past its end does not. */
void *ubel_gc_alloc(uint64_t size, uint64_t ptrmask);

/* An object with no pointers inside, of any size (strings, byte buffers). Large ones are
 * marked but never scanned. Same as ubel_gc_alloc(size, 0). */
void *ubel_gc_alloc_noscan(uint64_t size);

/* `count` elements of `elem_size` bytes, zeroed, each with the pointer layout `elem_ptrmask`
 * (bit i = pointer-word i of one element). With a non-zero mask `elem_size` must be a whole
 * number of words, at most 64 of them, and the mask must stay inside the element. The total
 * size is unlimited. A mask of 0 makes it pointer-free. */
void *ubel_gc_alloc_array(uint64_t elem_size, uint64_t count, uint64_t elem_ptrmask);

void  ubel_gc_collect(void);
void  ubel_gc_get_stats(ubel_gc_stats *out);
void  ubel_gc_reset_stats(void);

/* Test knob: lower (or restore) the minimum allocation volume between
 * collections. The UBEL_GC_TRIGGER_KB environment variable sets it at startup. */
void  ubel_gc_set_min_trigger_kb(uint64_t kb);

/* Debug mode: collect before every `every`-th allocation (1 = before every one, 0 = off). The
 * UBEL_GC_STRESS=N environment variable sets it at startup, so a whole program or test suite can
 * run under it unchanged. A pointer that only a register or a half-initialised object holds, a
 * missing pointer-mask bit or a mis-sized object shows up as damage at the very next allocation
 * instead of whenever the heap happens to fill. Very slow; for testing only. */
void  ubel_gc_set_stress(uint64_t every);

/* Test knob: replace the clock the collector times itself with (NULL restores ubel_now_ns). A test
 * feeds it a value equal to the address of a dead object, to prove no clock reading is left in a
 * stack frame the scan reads: such a word would keep that object alive. */
void  ubel_gc_set_clock(uint64_t (*now)(void));

/* Global roots. The stack, the registers and scannable arenas are roots; a pointer kept in a global
 * or static variable is not, unless the memory holding it is registered. Every aligned word in
 * [addr, addr + bytes) is then treated as a possible pointer at each collection, conservatively like
 * the stack. A region is identified by its start address: adding a start that is already registered
 * changes its length. The memory must stay valid until ubel_gc_remove_root(addr). A NULL address, a
 * size under one word, or removing an address that is not registered aborts, like the allocation
 * misuse cases. Not thread-safe, like the rest of the runtime. */
void  ubel_gc_add_root(void *addr, uint64_t bytes);
void  ubel_gc_remove_root(void *addr);

/* ----------------------------------------------------------------- MID --- */

/* The first four fields are shared with %Arena in the bench .ll files. Keep them in
 * sync; the IR never touches the fields after chunk_size. The IR inlines the
 * bump fast path (cur/end) and only calls ubel_arena_grow when the current
 * chunk is full. Request sizes must be multiples of 16. Arena memory is not
 * zeroed.
 *
 * A plain arena is never scanned by the GC, so it must not hold the only
 * reference to a GC object (the "hidden root" hazard). A scannable arena
 * (ubel_arena_create_scan) is treated as a conservative root set by every
 * collection, for arenas whose contents may point into the GC heap. */
typedef struct ubel_arena {
    char    *cur;
    char    *end;
    void    *chunks;
    uint64_t chunk_size;
    struct ubel_arena *scan_next; /* registry of scannable arenas (runtime only) */
    struct ubel_arena *scan_prev;
    uint32_t scannable;
} ubel_arena;

ubel_arena *ubel_arena_create(uint64_t chunk_size); /* 0 = default (64 KiB) */
ubel_arena *ubel_arena_create_scan(uint64_t chunk_size);
void       *ubel_arena_grow(ubel_arena *a, uint64_t size);
void        ubel_arena_destroy(ubel_arena *a);

#ifdef __cplusplus
}
#endif

#endif /* UBEL_RT_H */
