/* The C interface, exercised the way a C program uses it. Prints "ok" and
 * exits 0 when every check passes; otherwise names the failing check. */
#include "blaze.h"

#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static int failures = 0;

#define CHECK(cond)                                                            \
    do {                                                                       \
        if (!(cond)) {                                                         \
            fprintf(stderr, "FAILED line %d: %s\n", __LINE__, #cond);          \
            failures++;                                                        \
        }                                                                      \
    } while (0)

static int is_str(const blaze_value *v, const char *expected) {
    size_t len = 0;
    const char *data = blaze_str_data(v, &len);
    return data && blaze_type_of(v) == BLAZE_STR && len == strlen(expected) &&
           memcmp(data, expected, len) == 0 && data[len] == '\0';
}

/* Whether the engine's last error is of `kind`; false, not a crash, if none. */
static int kind_is(const blaze_engine *engine, const char *kind) {
    const char *actual = blaze_error_kind(engine);
    return actual != NULL && strcmp(actual, kind) == 0;
}

static int is_int(const blaze_value *v, int64_t expected) {
    int64_t n = 0;
    return v && blaze_to_int(v, &n) == BLAZE_OK && n == expected;
}

/* A host function: scales its argument by the factor userdata points to. */
static blaze_value *scale(void *userdata, blaze_value *const *args, size_t nargs) {
    int64_t n;
    if (nargs != 1 || blaze_to_int(args[0], &n) != BLAZE_OK) {
        blaze_raise("TypeError", "scale() takes one int");
        return NULL;
    }
    return blaze_int(n * *(int64_t *)userdata);
}

static char captured[256];
static void capture(void *userdata, const char *text, size_t len) {
    (void)userdata;
    strncat(captured, text, len);
}

static void *interrupt_later(void *handle) {
    usleep(100 * 1000);
    blaze_interrupt((blaze_interrupter *)handle);
    return NULL;
}

int main(void) {
    CHECK(strlen(blaze_version()) > 0);

    blaze_engine *engine = blaze_engine_new(0);
    CHECK(engine != NULL);

    /* Definitions persist; call and eval return owned values. */
    CHECK(blaze_run(engine, "def greet(name) { return f\"hello, {name}\" }\ntotal = 40") == BLAZE_OK);
    CHECK(blaze_error_kind(engine) == NULL);
    blaze_value *who = blaze_str("C", 1);
    blaze_value *args[1] = {who};
    blaze_value *greeting = blaze_call(engine, "greet", args, 1);
    CHECK(is_str(greeting, "hello, C"));
    blaze_value_free(greeting);
    blaze_value_free(who);

    blaze_value *sum = blaze_eval(engine, "total + 2");
    CHECK(is_int(sum, 42));
    blaze_value_free(sum);

    /* Structured values both ways, in insertion order. */
    blaze_value *dict = blaze_dict();
    blaze_value *key = blaze_str("b", 1), *one = blaze_int(1);
    blaze_value *list = blaze_list(), *half = blaze_float(0.5);
    CHECK(blaze_push(list, half) == BLAZE_OK);
    CHECK(blaze_dict_insert(dict, key, one) == BLAZE_OK);
    blaze_value *key2 = blaze_str("a", 1);
    CHECK(blaze_dict_insert(dict, key2, list) == BLAZE_OK);
    CHECK(blaze_set(engine, "config", dict) == BLAZE_OK);
    blaze_value_free(dict);
    blaze_value_free(key);
    blaze_value_free(key2);
    blaze_value_free(one);
    blaze_value_free(list);
    blaze_value_free(half);

    blaze_value *back = blaze_eval(engine, "config");
    CHECK(blaze_type_of(back) == BLAZE_DICT && blaze_len(back) == 2);
    CHECK(is_str(blaze_dict_key(back, 0), "b"));
    CHECK(is_int(blaze_dict_value(back, 0), 1));
    const blaze_value *inner = blaze_dict_value(back, 1);
    double f = 0;
    CHECK(blaze_type_of(inner) == BLAZE_LIST && blaze_to_float(blaze_item(inner, 0), &f) == BLAZE_OK && f == 0.5);
    blaze_value_free(back);

    blaze_value *big = blaze_eval(engine, "2 ** 100");
    char *digits = blaze_bigint_string(big);
    CHECK(blaze_type_of(big) == BLAZE_BIGINT && strcmp(digits, "1267650600228229401496703205376") == 0);
    blaze_string_free(digits);
    blaze_value_free(big);

    /* An undefined global is NULL with no error; a function has no C form. */
    CHECK(blaze_get(engine, "nope") == NULL && blaze_error_kind(engine) == NULL);
    CHECK(blaze_get(engine, "greet") == NULL && kind_is(engine, "TypeError"));

    /* Errors: placed, typed, and the engine survives them. */
    CHECK(blaze_run(engine, "x = 1\ny = (2 +") == BLAZE_ERROR);
    CHECK(kind_is(engine, "SyntaxError") && blaze_error_line(engine) == 2);
    CHECK(blaze_run(engine, "d = {}\nd[\"missing\"]") == BLAZE_ERROR);
    CHECK(kind_is(engine, "KeyError") && blaze_error_line(engine) == 2);
    CHECK(blaze_error_traceback(engine) != NULL);
    CHECK(blaze_run(engine, "ok = 1") == BLAZE_OK && blaze_error_kind(engine) == NULL);

    /* A host function, with userdata, whose error Blaze catches by kind. */
    int64_t factor = 3;
    CHECK(blaze_register(engine, "scale", scale, &factor) == BLAZE_OK);
    blaze_value *scaled = blaze_eval(engine, "scale(14)");
    CHECK(is_int(scaled, 42));
    blaze_value_free(scaled);
    CHECK(blaze_run(engine, "try { scale(\"x\") } catch e (TypeError) { caught = e.message }") == BLAZE_OK);
    blaze_value *caught = blaze_get(engine, "caught");
    CHECK(is_str(caught, "scale() takes one int"));
    blaze_value_free(caught);

    /* Sandboxed by default; a capability opens its route. */
    CHECK(blaze_run(engine, "import fs") == BLAZE_ERROR);
    CHECK(kind_is(engine, "PermissionError"));
    blaze_grant(engine, BLAZE_CAP_FILES);
    CHECK(blaze_run(engine, "import fs") == BLAZE_OK);

    /* Output goes where the host says. */
    blaze_set_output(engine, capture, NULL);
    CHECK(blaze_run(engine, "print(\"from blaze\", 1)") == BLAZE_OK);
    CHECK(strcmp(captured, "from blaze 1\n") == 0);

    /* A limit the script cannot catch. */
    blaze_set_limits(engine, 100, 0, 0, 0);
    CHECK(blaze_run(engine, "while true { try { x = 1 } catch e { } }") == BLAZE_ERROR);
    CHECK(kind_is(engine, "TimeoutError"));
    blaze_set_limits(engine, 0, 0, 0, 0);

    /* An interrupt from another thread. */
    blaze_interrupter *handle = blaze_interrupter_new(engine);
    pthread_t thread;
    pthread_create(&thread, NULL, interrupt_later, handle);
    CHECK(blaze_run(engine, "while true { }") == BLAZE_ERROR);
    CHECK(kind_is(engine, "KeyboardInterrupt"));
    pthread_join(thread, NULL);
    blaze_interrupter_free(handle);

    /* Misuse is reported, not crashed on. */
    CHECK(blaze_run(NULL, "x = 1") == BLAZE_MISUSE);
    CHECK(blaze_run(engine, NULL) == BLAZE_MISUSE);
    CHECK(blaze_str("\xff", 1) == NULL);

    /* Two engines are independent. */
    blaze_engine *other = blaze_engine_new(BLAZE_CAP_ALL);
    CHECK(blaze_run(other, "total = 1") == BLAZE_OK);
    blaze_value *mine = blaze_eval(engine, "total");
    CHECK(is_int(mine, 40));
    blaze_value_free(mine);
    blaze_engine_free(other);

    blaze_engine_free(engine);
    if (failures == 0) {
        printf("ok\n");
    }
    return failures == 0 ? 0 : 1;
}
