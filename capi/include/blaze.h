/*
 * blaze.h -- embedding the Blaze interpreter in C, C++, or anything that can
 * call C. Link with the blaze_embed library: -lblaze_embed, or
 * blaze_embed.dll.lib on Windows.
 *
 *     blaze_engine *engine = blaze_engine_new(0);   // sandboxed
 *     if (blaze_run(engine, "def add(a, b) { return a + b }") != BLAZE_OK)
 *         fprintf(stderr, "%s\n", blaze_error_message(engine));
 *     blaze_value *args[2] = { blaze_int(2), blaze_int(3) };
 *     blaze_value *sum = blaze_call(engine, "add", args, 2);
 *     int64_t n;
 *     blaze_to_int(sum, &n);                         // n == 5
 *     blaze_value_free(sum);
 *     blaze_value_free(args[0]);
 *     blaze_value_free(args[1]);
 *     blaze_engine_free(engine);
 *
 * Rules that hold throughout:
 *
 *  - An engine is one interpreter with a heap of its own. Any number may exist,
 *    but each must be used only from the thread that created it. The one
 *    exception is blaze_interrupt(), which any thread may call.
 *  - Every blaze_value* a function *returns* is owned by the caller and must be
 *    released with blaze_value_free(). Pointers a function takes are borrowed;
 *    it copies what it needs. A pointer from blaze_item(), blaze_dict_key(), or
 *    blaze_dict_value() is borrowed from its container and lives as long as it.
 *  - Strings passed in are UTF-8. Strings returned are UTF-8 and
 *    NUL-terminated, and stay valid until the next call on the same engine.
 *  - Nothing here prints, exits the process, or lets an error unwind into the
 *    caller. A failure is a return value, and its details are read back with
 *    blaze_error_kind() and friends.
 *  - An engine starts sandboxed: no files, network, subprocesses, native
 *    libraries, threads, GUI, environment, or standard input, until granted by
 *    the capability bits passed to blaze_engine_new() or blaze_grant().
 */
#ifndef BLAZE_H
#define BLAZE_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct blaze_engine blaze_engine;
typedef struct blaze_value blaze_value;
typedef struct blaze_interrupter blaze_interrupter;

/* What a call that can fail returns. */
typedef enum {
    BLAZE_OK = 0,
    /* The code raised, did not parse, or broke a limit; see blaze_error_*. */
    BLAZE_ERROR = 1,
    /* The call itself was wrong: a NULL engine, invalid UTF-8, a value of the
     * wrong type for the operation. */
    BLAZE_MISUSE = 2
} blaze_status;

/* Capabilities, as bits for blaze_engine_new() and blaze_grant(). */
#define BLAZE_CAP_FILES       (1u << 0) /* open, fs, sqlite, importing from disk */
#define BLAZE_CAP_NETWORK     (1u << 1) /* net */
#define BLAZE_CAP_PROCESSES   (1u << 2) /* process */
#define BLAZE_CAP_FFI         (1u << 3) /* ffi: loading native libraries */
#define BLAZE_CAP_THREADS     (1u << 4) /* thread */
#define BLAZE_CAP_GUI         (1u << 5) /* tkinter */
#define BLAZE_CAP_ENVIRONMENT (1u << 6) /* sys.getenv, sys.cwd, ... */
#define BLAZE_CAP_STDIN       (1u << 7) /* input, sys.read_line, ... */
#define BLAZE_CAP_ALL         (0xffu)

/* The library's version, e.g. "1.2.0". Static; never freed. */
const char *blaze_version(void);

/* --- engines ------------------------------------------------------------- */

/* A new interpreter granted the capabilities in `capabilities` (0 for none). */
blaze_engine *blaze_engine_new(unsigned capabilities);
void blaze_engine_free(blaze_engine *engine);
void blaze_grant(blaze_engine *engine, unsigned capabilities);

/* Bound every later run, eval, and call; 0 means unbounded. A run past a limit
 * stops with BLAZE_ERROR and kind "TimeoutError", "RecursionError", or
 * "MemoryError". The script cannot catch it, and the engine stays usable. */
void blaze_set_limits(blaze_engine *engine, uint64_t time_ms, uint64_t steps,
                      uint64_t depth, uint64_t heap_objects);

/* Send print() and sys.write() to `sink` instead of standard output. */
typedef void (*blaze_output_fn)(void *userdata, const char *text, size_t len);
void blaze_set_output(blaze_engine *engine, blaze_output_fn sink, void *userdata);

/* Run statements. Definitions and globals persist into later calls. */
blaze_status blaze_run(blaze_engine *engine, const char *source);

/* Evaluate one expression. NULL on failure. */
blaze_value *blaze_eval(blaze_engine *engine, const char *expression);

/* Call a function, or anything callable bound to a global, by name. */
blaze_value *blaze_call(blaze_engine *engine, const char *name,
                        blaze_value *const *args, size_t nargs);

/* A global's value. NULL if it is not defined -- then blaze_error_kind() is
 * NULL -- or if it has no C form (a function, an object): then it is set. */
blaze_value *blaze_get(blaze_engine *engine, const char *name);
blaze_status blaze_set(blaze_engine *engine, const char *name, const blaze_value *value);

/* The last failure on this engine, or NULL / 0 if the last call succeeded.
 * Kind is Blaze's name for the error: "SyntaxError", "KeyError", ... */
const char *blaze_error_kind(const blaze_engine *engine);
const char *blaze_error_message(const blaze_engine *engine);
int blaze_error_line(const blaze_engine *engine);
const char *blaze_error_traceback(const blaze_engine *engine);

/* --- host functions ------------------------------------------------------ */

/* A C function callable from Blaze. `args` are borrowed for the call. Return
 * an owned value -- the engine frees it -- or NULL after blaze_raise(). */
typedef blaze_value *(*blaze_host_fn)(void *userdata, blaze_value *const *args, size_t nargs);
blaze_status blaze_register(blaze_engine *engine, const char *name, blaze_host_fn fn,
                            void *userdata);

/* Inside a host function: raise an error of `kind` in the calling Blaze code,
 * then return NULL. Blaze's `catch e (KeyError)` catches it by kind. */
void blaze_raise(const char *kind, const char *message);

/* --- interrupts ---------------------------------------------------------- */

/* A handle that stops a run in progress from any thread: blaze_interrupt()
 * ends it with kind "KeyboardInterrupt", and the engine stays usable. The
 * handle may outlive its engine; free it with blaze_interrupter_free(). */
blaze_interrupter *blaze_interrupter_new(blaze_engine *engine);
void blaze_interrupt(blaze_interrupter *interrupter);
void blaze_interrupter_free(blaze_interrupter *interrupter);

/* --- values -------------------------------------------------------------- */

typedef enum {
    BLAZE_NIL,
    BLAZE_BOOL,
    BLAZE_INT,
    BLAZE_BIGINT, /* outside int64_t; read it with blaze_bigint_string() */
    BLAZE_FLOAT,
    BLAZE_STR,
    BLAZE_BYTES,
    BLAZE_LIST,
    BLAZE_TUPLE,
    BLAZE_SET,
    BLAZE_DICT
} blaze_type;

blaze_value *blaze_nil(void);
blaze_value *blaze_bool(int b);
blaze_value *blaze_int(int64_t n);
blaze_value *blaze_float(double f);
/* `len` bytes of UTF-8; NULL if they are not valid UTF-8. */
blaze_value *blaze_str(const char *text, size_t len);
blaze_value *blaze_bytes(const uint8_t *data, size_t len);
blaze_value *blaze_list(void);
blaze_value *blaze_tuple(void);
blaze_value *blaze_dict(void);
/* Append a copy of `item` to a list, tuple, or set value. */
blaze_status blaze_push(blaze_value *sequence, const blaze_value *item);
/* Insert copies of `key` and `value` into a dict value. */
blaze_status blaze_dict_insert(blaze_value *dict, const blaze_value *key,
                               const blaze_value *value);

blaze_type blaze_type_of(const blaze_value *value);
blaze_status blaze_to_bool(const blaze_value *value, int *out);
blaze_status blaze_to_int(const blaze_value *value, int64_t *out);
/* An int converts too, as Blaze converts one. */
blaze_status blaze_to_float(const blaze_value *value, double *out);
/* A str's UTF-8 or a bytes' contents, and their length in bytes. The pointer
 * is borrowed from the value. A str is NUL-terminated; bytes need not be. */
const char *blaze_str_data(const blaze_value *value, size_t *len);
/* A BLAZE_BIGINT (or BLAZE_INT) in decimal. Owned: free with blaze_string_free. */
char *blaze_bigint_string(const blaze_value *value);
void blaze_string_free(char *text);

/* Elements of a list, tuple, or set, and entries of a dict. */
size_t blaze_len(const blaze_value *value);
const blaze_value *blaze_item(const blaze_value *value, size_t index);
const blaze_value *blaze_dict_key(const blaze_value *dict, size_t index);
const blaze_value *blaze_dict_value(const blaze_value *dict, size_t index);

blaze_value *blaze_value_clone(const blaze_value *value);
void blaze_value_free(blaze_value *value);

#ifdef __cplusplus
}
#endif

#endif /* BLAZE_H */
