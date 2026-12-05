/* The C side of ffi_04_size.ubl: size_t and ptrdiff_t, which are 32 or 64 bits with the target. */
#include <stddef.h>
size_t c_size_echo(size_t x) { return x + 1; }
ptrdiff_t c_ssize_neg(ptrdiff_t x) { return -x; }
