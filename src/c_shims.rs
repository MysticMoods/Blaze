//! C11 runtime shims emitted on demand by the Hosted C backend ([`crate::codegen`]).

/// Hosted C11 helpers for exceptions (`setjmp`/`longjmp`), `VAL_BYTES`, slicing,
/// membership (`in`/`not in`), and standard string/bytes/list/dict methods.
pub const HOSTED_CORE_SHIMS: &str = r#"
typedef struct BlazeExcFrame {
    jmp_buf env;
    struct BlazeExcFrame* prev;
    int tmp_mark;
    int is_cleanup;
    Value** cleanup_vars;
    int n_cleanup_vars;
} BlazeExcFrame;

static BlazeExcFrame* blaze_exc_top = NULL;
static Value blaze_exc_value = { VAL_NIL, { 0 } };

void blaze_throw(Value err) {
    Value prev_exc = blaze_exc_value;
    blaze_exc_value = err;
    blaze_release(prev_exc);
    while (blaze_exc_top) {
        BlazeExcFrame* f = blaze_exc_top;
        blaze_exc_top = f->prev;
        if (f->is_cleanup) {
            for (int i = 0; i < f->n_cleanup_vars; i++) {
                blaze_release(*(f->cleanup_vars[i]));
                *(f->cleanup_vars[i]) = val_nil();
            }
            continue;
        }
        blaze_tmp_drain(f->tmp_mark);
        longjmp(f->env, 1);
    }
    Value msg = val_str_from(blaze_exc_value);
    fflush(stdout);
    fprintf(stderr, "Uncaught exception: %s\n", msg.type == VAL_STR ? msg.str_ptr->data : "<error>");
    blaze_release(msg);
    blaze_release(blaze_exc_value);
    blaze_exc_value = val_nil();
    blaze_tmp_drain(0);
    exit(1);
}

Value blaze_make_error(const char* message) {
    const char* colon = strstr(message, ": ");
    Value err = val_object("Error");
    if (colon && colon > message && (size_t)(colon - message) < 40) {
        size_t klen = (size_t)(colon - message);
        char* kind = malloc(klen + 1);
        memcpy(kind, message, klen);
        kind[klen] = '\0';
        Value vk = val_str(kind);
        Value vm = val_str(colon + 2);
        val_setprop(err, "kind", vk);
        val_setprop(err, "message", vm);
        blaze_release(vk);
        blaze_release(vm);
        free(kind);
    } else {
        Value vk = val_str("RuntimeError");
        Value vm = val_str(message);
        val_setprop(err, "kind", vk);
        val_setprop(err, "message", vm);
        blaze_release(vk);
        blaze_release(vm);
    }
    return err;
}

int blaze_exc_matches(Value err, int count, ...) {
    if (count == 0) return 1;
    const char* kind = "Error";
    if (err.type == VAL_OBJECT && err.obj_ptr) {
        kind = err.obj_ptr->class_name;
        for (int i = 0; i < err.obj_ptr->length; i++) {
            if (strcmp(err.obj_ptr->fields[i].name, "kind") == 0 && err.obj_ptr->fields[i].val.type == VAL_STR) {
                kind = err.obj_ptr->fields[i].val.str_ptr->data;
                break;
            }
        }
    }
    va_list ap;
    va_start(ap, count);
    int matched = 0;
    for (int i = 0; i < count; i++) {
        const char* want = va_arg(ap, const char*);
        if (strcmp(kind, want) == 0 || strcmp(want, "Exception") == 0) {
            matched = 1;
            break;
        }
    }
    va_end(ap);
    return matched;
}

Value val_bytes(const unsigned char* data, int len) {
    if (len < 0) len = 0;
    Value v;
    v.type = VAL_BYTES;
    v.bytes_ptr = malloc(sizeof(BlazeBytes));
    v.bytes_ptr->rc = 1;
    v.bytes_ptr->length = len;
    v.bytes_ptr->data = malloc((size_t)len + 1);
    if (len > 0 && data) memcpy(v.bytes_ptr->data, data, (size_t)len);
    v.bytes_ptr->data[len] = '\0';
    return v;
}

static long long blaze_clamp_idx(long long idx, long long len, int is_start, long long step) {
    if (idx < 0) idx += len;
    if (step > 0) {
        if (idx < 0) return 0;
        if (idx > len) return len;
        return idx;
    } else {
        if (idx < -1) return -1;
        if (idx >= len) return is_start ? (len - 1) : (len - 1);
        return idx;
    }
}

Value val_slice(Value seq, Value start_v, Value end_v, Value step_v) {
    long long step = (step_v.type == VAL_INT) ? step_v.int_val : 1;
    if (step == 0) blaze_fail("ValueError: slice step cannot be zero");
    if (seq.type == VAL_STR && seq.str_ptr) {
        long long len = (long long)strlen(seq.str_ptr->data);
        long long s = (start_v.type == VAL_INT) ? blaze_clamp_idx(start_v.int_val, len, 1, step) : (step > 0 ? 0 : len - 1);
        long long e = (end_v.type == VAL_INT) ? blaze_clamp_idx(end_v.int_val, len, 0, step) : (step > 0 ? len : -1);
        char* buf = malloc((size_t)len + 1);
        int n = 0;
        if (step > 0) {
            for (long long i = s; i < e; i += step) buf[n++] = seq.str_ptr->data[i];
        } else {
            for (long long i = s; i > e; i += step) buf[n++] = seq.str_ptr->data[i];
        }
        buf[n] = '\0';
        Value r = val_str(buf);
        free(buf);
        return r;
    }
    if (seq.type == VAL_BYTES && seq.bytes_ptr) {
        long long len = seq.bytes_ptr->length;
        long long s = (start_v.type == VAL_INT) ? blaze_clamp_idx(start_v.int_val, len, 1, step) : (step > 0 ? 0 : len - 1);
        long long e = (end_v.type == VAL_INT) ? blaze_clamp_idx(end_v.int_val, len, 0, step) : (step > 0 ? len : -1);
        unsigned char* buf = malloc((size_t)len + 1);
        int n = 0;
        if (step > 0) {
            for (long long i = s; i < e; i += step) buf[n++] = seq.bytes_ptr->data[i];
        } else {
            for (long long i = s; i > e; i += step) buf[n++] = seq.bytes_ptr->data[i];
        }
        Value r = val_bytes(buf, n);
        free(buf);
        return r;
    }
    if (seq.type == VAL_LIST && seq.list_ptr) {
        long long len = seq.list_ptr->length;
        long long s = (start_v.type == VAL_INT) ? blaze_clamp_idx(start_v.int_val, len, 1, step) : (step > 0 ? 0 : len - 1);
        long long e = (end_v.type == VAL_INT) ? blaze_clamp_idx(end_v.int_val, len, 0, step) : (step > 0 ? len : -1);
        Value out = val_list();
        if (step > 0) {
            for (long long i = s; i < e; i += step) list_append(&out, blaze_retain(seq.list_ptr->items[i]));
        } else {
            for (long long i = s; i > e; i += step) list_append(&out, blaze_retain(seq.list_ptr->items[i]));
        }
        return out;
    }
    blaze_fail("TypeError: object is not sliceable");
    return val_nil();
}

Value val_in(Value needle, Value haystack) {
    if (haystack.type == VAL_STR && haystack.str_ptr) {
        if (needle.type != VAL_STR || !needle.str_ptr) blaze_fail("TypeError: 'in <string>' requires string");
        return val_bool(strstr(haystack.str_ptr->data, needle.str_ptr->data) != NULL);
    }
    if (haystack.type == VAL_LIST && haystack.list_ptr) {
        for (int i = 0; i < haystack.list_ptr->length; i++) {
            if (val_eq(needle, haystack.list_ptr->items[i]).int_val) return val_bool(1);
        }
        return val_bool(0);
    }
    if (haystack.type == VAL_DICT && haystack.dict_ptr) {
        for (int i = 0; i < haystack.dict_ptr->length; i++) {
            if (val_eq(needle, haystack.dict_ptr->entries[i].key).int_val) return val_bool(1);
        }
        return val_bool(0);
    }
    if (haystack.type == VAL_BYTES && haystack.bytes_ptr) {
        if (needle.type == VAL_INT) {
            if (needle.int_val < 0 || needle.int_val > 255) return val_bool(0);
            unsigned char b = (unsigned char)needle.int_val;
            for (int i = 0; i < haystack.bytes_ptr->length; i++) {
                if (haystack.bytes_ptr->data[i] == b) return val_bool(1);
            }
            return val_bool(0);
        }
        if (needle.type == VAL_BYTES && needle.bytes_ptr) {
            int nlen = needle.bytes_ptr->length;
            if (nlen == 0) return val_bool(1);
            for (int i = 0; i + nlen <= haystack.bytes_ptr->length; i++) {
                if (memcmp(haystack.bytes_ptr->data + i, needle.bytes_ptr->data, (size_t)nlen) == 0) return val_bool(1);
            }
            return val_bool(0);
        }
    }
    blaze_fail("TypeError: argument is not iterable");
    return val_bool(0);
}

static int blaze_is_space(char c) {
    return c == ' ' || c == '\t' || c == '\n' || c == '\r' || c == '\v' || c == '\f';
}

Value blaze_str_method(Value obj, const char* name, int argc, Value* argv, int* handled) {
    *handled = 1;
    const char* s = obj.str_ptr->data;
    size_t slen = strlen(s);
    if (strcmp(name, "upper") == 0 && argc == 0) {
        char* d = val_strdup(s);
        for (size_t i = 0; d[i]; i++) if (d[i] >= 'a' && d[i] <= 'z') d[i] -= 32;
        Value r = val_str(d); free(d); return r;
    }
    if (strcmp(name, "lower") == 0 && argc == 0) {
        char* d = val_strdup(s);
        for (size_t i = 0; d[i]; i++) if (d[i] >= 'A' && d[i] <= 'Z') d[i] += 32;
        Value r = val_str(d); free(d); return r;
    }
    if (strcmp(name, "find") == 0 && argc >= 1 && argv[0].type == VAL_STR) {
        const char* sub = argv[0].str_ptr->data;
        long long start = (argc >= 2 && argv[1].type == VAL_INT) ? argv[1].int_val : 0;
        if (start < 0) start += (long long)slen;
        if (start < 0) start = 0;
        if ((size_t)start > slen) return val_int(-1);
        const char* found = strstr(s + start, sub);
        return val_int(found ? (long long)(found - s) : -1);
    }
    if (strcmp(name, "startswith") == 0 && argc == 1 && argv[0].type == VAL_STR) {
        const char* p = argv[0].str_ptr->data;
        size_t plen = strlen(p);
        return val_bool(slen >= plen && memcmp(s, p, plen) == 0);
    }
    if (strcmp(name, "endswith") == 0 && argc == 1 && argv[0].type == VAL_STR) {
        const char* p = argv[0].str_ptr->data;
        size_t plen = strlen(p);
        return val_bool(slen >= plen && memcmp(s + slen - plen, p, plen) == 0);
    }
    if ((strcmp(name, "strip") == 0 || strcmp(name, "lstrip") == 0 || strcmp(name, "rstrip") == 0) && argc <= 1) {
        const char* chars = (argc == 1 && argv[0].type == VAL_STR) ? argv[0].str_ptr->data : NULL;
        size_t l = 0, r = slen;
        if (strcmp(name, "rstrip") != 0) {
            while (l < r && (chars ? strchr(chars, s[l]) != NULL : blaze_is_space(s[l]))) l++;
        }
        if (strcmp(name, "lstrip") != 0) {
            while (r > l && (chars ? strchr(chars, s[r - 1]) != NULL : blaze_is_space(s[r - 1]))) r--;
        }
        char* out = malloc(r - l + 1);
        memcpy(out, s + l, r - l);
        out[r - l] = '\0';
        Value rv = val_str(out); free(out); return rv;
    }
    if (strcmp(name, "split") == 0 && argc <= 1) {
        Value out = val_list();
        if (argc == 0) {
            size_t i = 0;
            while (i < slen) {
                while (i < slen && blaze_is_space(s[i])) i++;
                if (i >= slen) break;
                size_t j = i;
                while (j < slen && !blaze_is_space(s[j])) j++;
                char* tok = malloc(j - i + 1);
                memcpy(tok, s + i, j - i); tok[j - i] = '\0';
                list_append(&out, val_str(tok));
                free(tok);
                i = j;
            }
        } else if (argv[0].type == VAL_STR) {
            const char* sep = argv[0].str_ptr->data;
            size_t seplen = strlen(sep);
            if (seplen == 0) blaze_fail("ValueError: empty separator");
            const char* cur = s;
            while (1) {
                const char* hit = strstr(cur, sep);
                if (!hit) { list_append(&out, val_str(cur)); break; }
                size_t part_len = (size_t)(hit - cur);
                char* part = malloc(part_len + 1);
                memcpy(part, cur, part_len); part[part_len] = '\0';
                list_append(&out, val_str(part));
                free(part);
                cur = hit + seplen;
            }
        }
        return out;
    }
    if (strcmp(name, "replace") == 0 && argc == 2 && argv[0].type == VAL_STR && argv[1].type == VAL_STR) {
        const char* old_s = argv[0].str_ptr->data;
        const char* new_s = argv[1].str_ptr->data;
        size_t olen = strlen(old_s), nlen = strlen(new_s);
        if (olen == 0) return blaze_retain(obj);
        size_t cap = slen + 64, len = 0;
        char* out = malloc(cap);
        const char* cur = s;
        while (1) {
            const char* hit = strstr(cur, old_s);
            size_t chunk = hit ? (size_t)(hit - cur) : strlen(cur);
            while (len + chunk + nlen + 1 > cap) { cap *= 2; out = realloc(out, cap); }
            memcpy(out + len, cur, chunk); len += chunk;
            if (!hit) break;
            memcpy(out + len, new_s, nlen); len += nlen;
            cur = hit + olen;
        }
        out[len] = '\0';
        Value rv = val_str(out); free(out); return rv;
    }
    if (strcmp(name, "join") == 0 && argc == 1 && argv[0].type == VAL_LIST) {
        BlazeList* lp = argv[0].list_ptr;
        size_t cap = 64, len = 0;
        char* out = malloc(cap);
        out[0] = '\0';
        for (int i = 0; i < lp->length; i++) {
            if (i > 0) {
                while (len + slen + 1 > cap) { cap *= 2; out = realloc(out, cap); }
                memcpy(out + len, s, slen); len += slen;
            }
            Value sv = val_str_from(lp->items[i]);
            const char* part = sv.type == VAL_STR ? sv.str_ptr->data : "";
            size_t plen = strlen(part);
            while (len + plen + 1 > cap) { cap *= 2; out = realloc(out, cap); }
            memcpy(out + len, part, plen); len += plen;
            blaze_release(sv);
        }
        out[len] = '\0';
        Value rv = val_str(out); free(out); return rv;
    }
    if (strcmp(name, "encode") == 0 && argc <= 1) {
        return val_bytes((const unsigned char*)s, (int)slen);
    }
    *handled = 0;
    return val_nil();
}

Value blaze_mod_sys_call(const char* name, int argc, Value* argv) {
    if (strcmp(name, "getenv") == 0 && (argc == 1 || argc == 2) && argv[0].type == VAL_STR && argv[0].str_ptr) {
        const char* val = getenv(argv[0].str_ptr->data);
        if (val) return val_str(val);
        return argc == 2 ? blaze_retain(argv[1]) : val_nil();
    }
    if (strcmp(name, "flush") == 0 && argc == 0) {
        fflush(stdout);
        return val_nil();
    }
    if (strcmp(name, "exit") == 0 && argc <= 1) {
        int code = (argc == 1 && argv[0].type == VAL_INT) ? (int)argv[0].int_val : 0;
        exit(code);
    }
    blaze_fail("AttributeError: unknown sys function");
    return val_nil();
}

Value val_bytes_from(Value v) {
    if (v.type == VAL_BYTES) return blaze_retain(v);
    if (v.type == VAL_STR && v.str_ptr) {
        return val_bytes((const unsigned char*)v.str_ptr->data, (int)strlen(v.str_ptr->data));
    }
    if (v.type == VAL_LIST && v.list_ptr) {
        size_t n = v.list_ptr->length;
        unsigned char* buf = malloc(n ? n : 1);
        for (size_t i = 0; i < n; i++) {
            Value it = v.list_ptr->items[i];
            long long bv = (it.type == VAL_INT) ? it.int_val : 0;
            buf[i] = (unsigned char)(bv & 0xFF);
        }
        Value out = val_bytes(buf, (int)n);
        free(buf);
        return out;
    }
    blaze_fail("TypeError: bytes() expects a list of byte ints or string");
    return val_nil();
}
"#;

/// Hosted C11 recursive-descent JSON parser and serializer (`import json`).
pub const JSON_C_SHIM: &str = r#"
typedef struct {
    char* buf;
    size_t len;
    size_t cap;
} BlazeSB;

static void bsb_init(BlazeSB* sb) {
    sb->cap = 128;
    sb->len = 0;
    sb->buf = malloc(sb->cap);
    sb->buf[0] = '\0';
}

static void bsb_append_n(BlazeSB* sb, const char* s, size_t n) {
    while (sb->len + n + 1 > sb->cap) {
        sb->cap *= 2;
        sb->buf = realloc(sb->buf, sb->cap);
    }
    memcpy(sb->buf + sb->len, s, n);
    sb->len += n;
    sb->buf[sb->len] = '\0';
}

static void bsb_append(BlazeSB* sb, const char* s) {
    bsb_append_n(sb, s, strlen(s));
}

static void bsb_append_json_str(BlazeSB* sb, const char* s) {
    bsb_append_n(sb, "\"", 1);
    for (size_t i = 0; s[i]; i++) {
        unsigned char c = (unsigned char)s[i];
        if (c == '"') bsb_append(sb, "\\\"");
        else if (c == '\\') bsb_append(sb, "\\\\");
        else if (c == '\n') bsb_append(sb, "\\n");
        else if (c == '\r') bsb_append(sb, "\\r");
        else if (c == '\t') bsb_append(sb, "\\t");
        else if (c == '\b') bsb_append(sb, "\\b");
        else if (c == '\f') bsb_append(sb, "\\f");
        else if (c < 0x20) {
            char esc[8];
            snprintf(esc, sizeof(esc), "\\u%04x", c);
            bsb_append(sb, esc);
        } else {
            char ch = (char)c;
            bsb_append_n(sb, &ch, 1);
        }
    }
    bsb_append_n(sb, "\"", 1);
}

static void blaze_json_dump_val(BlazeSB* sb, Value v) {
    if (v.type == VAL_NIL) bsb_append(sb, "null");
    else if (v.type == VAL_BOOL) bsb_append(sb, v.int_val ? "true" : "false");
    else if (v.type == VAL_INT) {
        char buf[32];
        snprintf(buf, sizeof(buf), "%" PRId64, (int64_t)v.int_val);
        bsb_append(sb, buf);
    } else if (v.type == VAL_FLOAT) {
        if (!isfinite(v.float_val)) blaze_fail("ValueError: Out of range float values are not JSON compliant");
        char buf[48];
        snprintf(buf, sizeof(buf), "%.17g", v.float_val);
        bsb_append(sb, buf);
    } else if (v.type == VAL_STR && v.str_ptr) {
        bsb_append_json_str(sb, v.str_ptr->data);
    } else if (v.type == VAL_LIST && v.list_ptr) {
        bsb_append_n(sb, "[", 1);
        for (int i = 0; i < v.list_ptr->length; i++) {
            if (i > 0) bsb_append(sb, ", ");
            blaze_json_dump_val(sb, v.list_ptr->items[i]);
        }
        bsb_append_n(sb, "]", 1);
    } else if (v.type == VAL_DICT && v.dict_ptr) {
        bsb_append_n(sb, "{", 1);
        for (int i = 0; i < v.dict_ptr->length; i++) {
            if (i > 0) bsb_append(sb, ", ");
            Value ks = val_str_from(v.dict_ptr->entries[i].key);
            bsb_append_json_str(sb, ks.type == VAL_STR ? ks.str_ptr->data : "");
            blaze_release(ks);
            bsb_append(sb, ": ");
            blaze_json_dump_val(sb, v.dict_ptr->entries[i].val);
        }
        bsb_append_n(sb, "}", 1);
    } else {
        blaze_fail("TypeError: Object is not JSON serializable");
    }
}

static void blaze_json_skip_ws(const char** p) {
    while (**p == ' ' || **p == '\t' || **p == '\n' || **p == '\r') (*p)++;
}

static Value blaze_json_parse_val(const char** p);

static Value blaze_json_parse_str(const char** p) {
    if (**p != '"') blaze_fail("JSONDecodeError: expected string");
    (*p)++;
    BlazeSB sb;
    bsb_init(&sb);
    while (**p && **p != '"') {
        char c = *(*p)++;
        if (c == '\\') {
            char e = *(*p)++;
            if (!e) { free(sb.buf); blaze_fail("JSONDecodeError: unterminated escape"); }
            if (e == '"' || e == '\\' || e == '/') bsb_append_n(&sb, &e, 1);
            else if (e == 'b') bsb_append_n(&sb, "\b", 1);
            else if (e == 'f') bsb_append_n(&sb, "\f", 1);
            else if (e == 'n') bsb_append_n(&sb, "\n", 1);
            else if (e == 'r') bsb_append_n(&sb, "\r", 1);
            else if (e == 't') bsb_append_n(&sb, "\t", 1);
            else if (e == 'u') {
                unsigned int cp = 0;
                for (int i = 0; i < 4; i++) {
                    char h = *(*p)++;
                    cp <<= 4;
                    if (h >= '0' && h <= '9') cp |= (unsigned int)(h - '0');
                    else if (h >= 'a' && h <= 'f') cp |= (unsigned int)(h - 'a' + 10);
                    else if (h >= 'A' && h <= 'F') cp |= (unsigned int)(h - 'A' + 10);
                    else { free(sb.buf); blaze_fail("JSONDecodeError: invalid \\u escape"); }
                }
                if (cp < 0x80) {
                    char ch = (char)cp;
                    bsb_append_n(&sb, &ch, 1);
                } else if (cp < 0x800) {
                    char u[2] = { (char)(0xC0 | (cp >> 6)), (char)(0x80 | (cp & 0x3F)) };
                    bsb_append_n(&sb, u, 2);
                } else {
                    char u[3] = { (char)(0xE0 | (cp >> 12)), (char)(0x80 | ((cp >> 6) & 0x3F)), (char)(0x80 | (cp & 0x3F)) };
                    bsb_append_n(&sb, u, 3);
                }
            } else {
                free(sb.buf);
                blaze_fail("JSONDecodeError: unknown escape sequence");
            }
        } else {
            bsb_append_n(&sb, &c, 1);
        }
    }
    if (**p != '"') { free(sb.buf); blaze_fail("JSONDecodeError: unterminated string"); }
    (*p)++;
    Value v = val_str(sb.buf);
    free(sb.buf);
    return v;
}

static Value blaze_json_parse_val(const char** p) {
    blaze_json_skip_ws(p);
    char c = **p;
    if (c == '\0') blaze_fail("JSONDecodeError: unexpected end of JSON");
    if (c == '"') return blaze_json_parse_str(p);
    if (c == '{') {
        (*p)++;
        blaze_json_skip_ws(p);
        Value d = val_dict();
        if (**p == '}') { (*p)++; return d; }
        while (1) {
            blaze_json_skip_ws(p);
            Value k = blaze_json_parse_str(p);
            blaze_json_skip_ws(p);
            if (**p != ':') { blaze_release(k); blaze_release(d); blaze_fail("JSONDecodeError: expected ':'"); }
            (*p)++;
            Value v = blaze_json_parse_val(p);
            val_dict_set(d, k, v);
            blaze_release(k);
            blaze_release(v);
            blaze_json_skip_ws(p);
            if (**p == ',') { (*p)++; continue; }
            if (**p == '}') { (*p)++; return d; }
            blaze_release(d);
            blaze_fail("JSONDecodeError: expected ',' or '}'");
        }
    }
    if (c == '[') {
        (*p)++;
        blaze_json_skip_ws(p);
        Value arr = val_list();
        if (**p == ']') { (*p)++; return arr; }
        while (1) {
            Value elem = blaze_json_parse_val(p);
            list_append(&arr, elem);
            blaze_json_skip_ws(p);
            if (**p == ',') { (*p)++; continue; }
            if (**p == ']') { (*p)++; return arr; }
            blaze_release(arr);
            blaze_fail("JSONDecodeError: expected ',' or ']'");
        }
    }
    if (strncmp(*p, "true", 4) == 0) { *p += 4; return val_bool(1); }
    if (strncmp(*p, "false", 5) == 0) { *p += 5; return val_bool(0); }
    if (strncmp(*p, "null", 4) == 0) { *p += 4; return val_nil(); }
    if (c == '-' || (c >= '0' && c <= '9')) {
        const char* start = *p;
        int is_float = 0;
        if (**p == '-') (*p)++;
        while (**p >= '0' && **p <= '9') (*p)++;
        if (**p == '.') { is_float = 1; (*p)++; while (**p >= '0' && **p <= '9') (*p)++; }
        if (**p == 'e' || **p == 'E') {
            is_float = 1; (*p)++;
            if (**p == '+' || **p == '-') (*p)++;
            while (**p >= '0' && **p <= '9') (*p)++;
        }
        if (*p == start || (*p == start + 1 && *start == '-')) blaze_fail("JSONDecodeError: invalid number");
        if (is_float) return val_float(strtod(start, NULL));
        return val_int(strtoll(start, NULL, 10));
    }
    blaze_fail("JSONDecodeError: unexpected character");
    return val_nil();
}

Value blaze_mod_json_call(const char* name, int argc, Value* argv) {
    if (strcmp(name, "dumps") == 0 && argc == 1) {
        BlazeSB sb;
        bsb_init(&sb);
        blaze_json_dump_val(&sb, argv[0]);
        Value r = val_str(sb.buf);
        free(sb.buf);
        return r;
    }
    if (strcmp(name, "loads") == 0 && argc == 1 && argv[0].type == VAL_STR && argv[0].str_ptr) {
        const char* p = argv[0].str_ptr->data;
        Value v = blaze_json_parse_val(&p);
        blaze_json_skip_ws(&p);
        if (*p != '\0') { blaze_release(v); blaze_fail("JSONDecodeError: trailing characters"); }
        return v;
    }
    blaze_fail("AttributeError: unknown json function");
    return val_nil();
}
"#;

/// Hosted C11 SQLite3 wrapper (`import sqlite`, auto-linked with `-lsqlite3`).
pub const SQLITE_C_SHIM: &str = r#"
#include <sqlite3.h>
#define BLAZE_MAX_SQLITE_CONNS 256
static sqlite3* blaze_sqlite_conns[BLAZE_MAX_SQLITE_CONNS] = { NULL };

static sqlite3* blaze_get_sqlite(long long id) {
    if (id <= 0 || id >= BLAZE_MAX_SQLITE_CONNS || !blaze_sqlite_conns[id]) {
        blaze_fail("ValueError: sqlite connection not found");
    }
    return blaze_sqlite_conns[id];
}

Value blaze_mod_sqlite_call(const char* name, int argc, Value* argv) {
    if (strcmp(name, "connect") == 0 && argc == 1 && argv[0].type == VAL_STR && argv[0].str_ptr) {
        int slot = 0;
        for (int i = 1; i < BLAZE_MAX_SQLITE_CONNS; i++) {
            if (!blaze_sqlite_conns[i]) { slot = i; break; }
        }
        if (slot == 0) blaze_fail("RuntimeError: too many open sqlite connections");
        sqlite3* db = NULL;
        if (sqlite3_open(argv[0].str_ptr->data, &db) != SQLITE_OK) {
            const char* msg = db ? sqlite3_errmsg(db) : "sqlite3_open failed";
            Value err = val_str(msg);
            if (db) sqlite3_close(db);
            blaze_throw(err);
        }
        blaze_sqlite_conns[slot] = db;
        return val_int(slot);
    }
    if (strcmp(name, "execute") == 0 && argc == 2 && argv[0].type == VAL_INT && argv[1].type == VAL_STR) {
        sqlite3* db = blaze_get_sqlite(argv[0].int_val);
        char* errmsg = NULL;
        if (sqlite3_exec(db, argv[1].str_ptr->data, NULL, NULL, &errmsg) != SQLITE_OK) {
            Value err = val_str(errmsg ? errmsg : sqlite3_errmsg(db));
            if (errmsg) sqlite3_free(errmsg);
            blaze_throw(err);
        }
        return val_int(0);
    }
    if (strcmp(name, "query") == 0 && argc == 2 && argv[0].type == VAL_INT && argv[1].type == VAL_STR) {
        sqlite3* db = blaze_get_sqlite(argv[0].int_val);
        sqlite3_stmt* stmt = NULL;
        if (sqlite3_prepare_v2(db, argv[1].str_ptr->data, -1, &stmt, NULL) != SQLITE_OK) {
            blaze_fail(sqlite3_errmsg(db));
        }
        int cols = sqlite3_column_count(stmt);
        Value rows = val_list();
        while (1) {
            int rc = sqlite3_step(stmt);
            if (rc == SQLITE_DONE) break;
            if (rc != SQLITE_ROW) {
                sqlite3_finalize(stmt);
                blaze_release(rows);
                blaze_fail(sqlite3_errmsg(db));
            }
            Value row = val_dict();
            for (int c = 0; c < cols; c++) {
                const char* cname = sqlite3_column_name(stmt, c);
                Value k = val_str(cname ? cname : "");
                int ctype = sqlite3_column_type(stmt, c);
                Value cv = val_nil();
                if (ctype == SQLITE_INTEGER) cv = val_int(sqlite3_column_int64(stmt, c));
                else if (ctype == SQLITE_FLOAT) cv = val_float(sqlite3_column_double(stmt, c));
                else if (ctype == SQLITE_TEXT) {
                    const unsigned char* txt = sqlite3_column_text(stmt, c);
                    cv = val_str(txt ? (const char*)txt : "");
                } else if (ctype == SQLITE_BLOB) {
                    cv = val_str("<blob>");
                }
                val_dict_set(row, k, cv);
                blaze_release(k);
                blaze_release(cv);
            }
            list_append(&rows, row);
        }
        sqlite3_finalize(stmt);
        return rows;
    }
    if (strcmp(name, "close") == 0 && argc == 1 && argv[0].type == VAL_INT) {
        long long id = argv[0].int_val;
        if (id > 0 && id < BLAZE_MAX_SQLITE_CONNS && blaze_sqlite_conns[id]) {
            sqlite3_close(blaze_sqlite_conns[id]);
            blaze_sqlite_conns[id] = NULL;
        }
        return val_nil();
    }
    blaze_fail("AttributeError: unknown sqlite function");
    return val_nil();
}
"#;

/// Hosted C11 native coroutine scheduler (`aio` + non-blocking TCP + channels + `poll(2)`).
pub const AIO_C_SHIM: &str = r#"
#include <poll.h>
#include <sys/socket.h>
#include <netinet/in.h>
#include <arpa/inet.h>
#include <netdb.h>
#include <fcntl.h>
#include <unistd.h>
#include <errno.h>
#include <time.h>

typedef enum {
    BLAZE_STEP_DONE = 0,
    BLAZE_STEP_YIELD = 1,
    BLAZE_STEP_ERR = 2
} BlazeStepStatus;

typedef enum {
    AIO_REQ_NONE = 0,
    AIO_REQ_CORO,
    AIO_REQ_SLEEP,
    AIO_REQ_TASK,
    AIO_REQ_GATHER,
    AIO_REQ_TCP_ACCEPT,
    AIO_REQ_TCP_CONNECT,
    AIO_REQ_TCP_READ,
    AIO_REQ_TCP_READ_ALL,
    AIO_REQ_TCP_WRITE,
    AIO_REQ_CHAN_SEND,
    AIO_REQ_CHAN_RECV
} BlazeAioReqKind;

struct BlazeAioReq {
    BlazeAioReqKind kind;
    Value val;
    long long id;
    long long arg;
    double seconds;
};

typedef enum {
    AIO_BLK_READY = 0,
    AIO_BLK_SLEEP,
    AIO_BLK_TASKS,
    AIO_BLK_ACCEPT,
    AIO_BLK_CONNECT,
    AIO_BLK_READ,
    AIO_BLK_READ_ALL,
    AIO_BLK_WRITE,
    AIO_BLK_CHAN_SEND,
    AIO_BLK_CHAN_RECV
} BlazeAioBlkKind;

typedef struct {
    Value coro;
    BlazeAioBlkKind blocked;
    long long wake_ms;
    int* wait_ids;
    int wait_count;
    int wants_list;
    long long handle;
    int conn_fd;
    unsigned char* io_buf;
    int io_len;
    int io_cap;
    int io_off;
    long long chan_id;
    Value chan_val;
    Value send_val;
    int send_is_err;
    int done;
    int has_err;
    int active_pos;
    Value result;
} BlazeAioTask;

typedef struct {
    int used;
    int fd;
    int is_listener;
} BlazeAioFd;

typedef struct {
    int used;
    size_t capacity;
    Value* items;
    size_t head;
    size_t len;
    size_t cap;
    int closed;
} BlazeAioChan;

typedef struct BlazeAioLoop {
    BlazeAioTask* tasks;
    int task_len;
    int task_cap;
    int* active;
    int active_len;
    int active_cap;
    int* ready;
    int ready_cap;
    struct pollfd* pfds;
    int* tmap;
    int pfd_cap;
    BlazeAioFd* fds;
    int fd_cap;
    BlazeAioChan* chans;
    int chan_cap;
} BlazeAioLoop;

static BlazeAioLoop* blaze_active_loop = NULL;

static long long blaze_now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (long long)ts.tv_sec * 1000LL + (long long)(ts.tv_nsec / 1000000LL);
}

static int blaze_set_nonblock(int fd) {
    int flags = fcntl(fd, F_GETFL, 0);
    if (flags < 0) return -1;
    return fcntl(fd, F_SETFL, flags | O_NONBLOCK);
}

static int blaze_loop_add_task(BlazeAioLoop* L, Value coro) {
    if (L->task_len >= L->task_cap) {
        L->task_cap = L->task_cap ? L->task_cap * 2 : 16;
        L->tasks = realloc(L->tasks, sizeof(BlazeAioTask) * (size_t)L->task_cap);
    }
    int id = L->task_len++;
    memset(&L->tasks[id], 0, sizeof(BlazeAioTask));
    L->tasks[id].coro = blaze_retain(coro);
    L->tasks[id].send_val = val_nil();
    L->tasks[id].chan_val = val_nil();
    L->tasks[id].result = val_nil();
    L->tasks[id].conn_fd = -1;
    if (L->active_len >= L->active_cap) {
        L->active_cap = L->active_cap ? L->active_cap * 2 : 32;
        L->active = realloc(L->active, sizeof(int) * (size_t)L->active_cap);
    }
    L->tasks[id].active_pos = L->active_len;
    L->active[L->active_len++] = id;
    return id;
}

static void blaze_loop_deactivate(BlazeAioLoop* L, int id) {
    int pos = L->tasks[id].active_pos;
    if (pos < 0 || pos >= L->active_len || L->active[pos] != id) return;
    int last_idx = L->active_len - 1;
    if (pos != last_idx) {
        int moved = L->active[last_idx];
        L->active[pos] = moved;
        L->tasks[moved].active_pos = pos;
    }
    L->active_len--;
    L->tasks[id].active_pos = -1;
}

static long long blaze_loop_alloc_fd(BlazeAioLoop* L, int fd, int is_listener) {
    for (int i = 1; i < L->fd_cap; i++) {
        if (!L->fds[i].used) {
            L->fds[i].used = 1;
            L->fds[i].fd = fd;
            L->fds[i].is_listener = is_listener;
            return i;
        }
    }
    int old = L->fd_cap;
    int nc = old ? old * 2 : 32;
    L->fds = realloc(L->fds, sizeof(BlazeAioFd) * (size_t)nc);
    for (int i = old; i < nc; i++) L->fds[i].used = 0;
    int id = old ? old : 1;
    L->fd_cap = nc;
    L->fds[id].used = 1;
    L->fds[id].fd = fd;
    L->fds[id].is_listener = is_listener;
    return id;
}

static BlazeAioFd* blaze_loop_get_fd(BlazeAioLoop* L, long long id) {
    if (id <= 0 || id >= L->fd_cap || !L->fds[id].used) return NULL;
    return &L->fds[id];
}

static void blaze_aio_try_io(BlazeAioLoop* L, int idx) {
    BlazeAioTask* t = &L->tasks[idx];
    if (t->blocked == AIO_BLK_ACCEPT) {
        BlazeAioFd* f = blaze_loop_get_fd(L, t->handle);
        if (!f || !f->is_listener) {
            t->send_val = blaze_make_error("ValueError: no such aio listener");
            t->send_is_err = 1;
            t->blocked = AIO_BLK_READY;
            return;
        }
        int cfd = accept(f->fd, NULL, NULL);
        if (cfd >= 0) {
            blaze_set_nonblock(cfd);
            long long cid = blaze_loop_alloc_fd(L, cfd, 0);
            t->send_val = val_int(cid);
            t->send_is_err = 0;
            t->blocked = AIO_BLK_READY;
        } else if (errno != EAGAIN && errno != EWOULDBLOCK) {
            t->send_val = blaze_make_error(strerror(errno));
            t->send_is_err = 1;
            t->blocked = AIO_BLK_READY;
        }
    } else if (t->blocked == AIO_BLK_CONNECT) {
        int err = 0;
        socklen_t len = sizeof(err);
        if (getsockopt(t->conn_fd, SOL_SOCKET, SO_ERROR, &err, &len) < 0) err = errno;
        if (err == 0) {
            long long cid = blaze_loop_alloc_fd(L, t->conn_fd, 0);
            t->conn_fd = -1;
            t->send_val = val_int(cid);
            t->send_is_err = 0;
            t->blocked = AIO_BLK_READY;
        } else {
            close(t->conn_fd);
            t->conn_fd = -1;
            t->send_val = blaze_make_error(strerror(err));
            t->send_is_err = 1;
            t->blocked = AIO_BLK_READY;
        }
    } else if (t->blocked == AIO_BLK_READ) {
        BlazeAioFd* f = blaze_loop_get_fd(L, t->handle);
        if (!f || f->is_listener) {
            t->send_val = blaze_make_error("ValueError: no such aio socket");
            t->send_is_err = 1;
            t->blocked = AIO_BLK_READY;
            return;
        }
        if (t->io_cap <= 0) {
            t->send_val = val_bytes((const unsigned char*)"", 0);
            t->send_is_err = 0;
            t->blocked = AIO_BLK_READY;
            return;
        }
        unsigned char* tmp = malloc((size_t)t->io_cap);
        ssize_t n = recv(f->fd, tmp, (size_t)t->io_cap, 0);
        if (n >= 0) {
            t->send_val = val_bytes(tmp, (int)n);
            t->send_is_err = 0;
            t->blocked = AIO_BLK_READY;
        } else if (errno != EAGAIN && errno != EWOULDBLOCK) {
            t->send_val = blaze_make_error(strerror(errno));
            t->send_is_err = 1;
            t->blocked = AIO_BLK_READY;
        }
        free(tmp);
    } else if (t->blocked == AIO_BLK_READ_ALL) {
        BlazeAioFd* f = blaze_loop_get_fd(L, t->handle);
        if (!f || f->is_listener) {
            t->send_val = blaze_make_error("ValueError: no such aio socket");
            t->send_is_err = 1;
            t->blocked = AIO_BLK_READY;
            return;
        }
        unsigned char chunk[4096];
        while (1) {
            ssize_t n = recv(f->fd, chunk, sizeof(chunk), 0);
            if (n == 0) {
                t->send_val = val_bytes(t->io_buf, t->io_len);
                t->send_is_err = 0;
                free(t->io_buf); t->io_buf = NULL; t->io_len = 0; t->io_cap = 0;
                t->blocked = AIO_BLK_READY;
                return;
            } else if (n > 0) {
                if (t->io_len + (int)n > t->io_cap) {
                    int nc = t->io_cap ? t->io_cap * 2 : 4096;
                    while (nc < t->io_len + (int)n) nc *= 2;
                    t->io_buf = realloc(t->io_buf, (size_t)nc);
                    t->io_cap = nc;
                }
                memcpy(t->io_buf + t->io_len, chunk, (size_t)n);
                t->io_len += (int)n;
            } else if (errno == EAGAIN || errno == EWOULDBLOCK) {
                return;
            } else {
                free(t->io_buf); t->io_buf = NULL; t->io_len = 0; t->io_cap = 0;
                t->send_val = blaze_make_error(strerror(errno));
                t->send_is_err = 1;
                t->blocked = AIO_BLK_READY;
                return;
            }
        }
    } else if (t->blocked == AIO_BLK_WRITE) {
        BlazeAioFd* f = blaze_loop_get_fd(L, t->handle);
        if (!f || f->is_listener) {
            free(t->io_buf); t->io_buf = NULL;
            t->send_val = blaze_make_error("ValueError: no such aio socket");
            t->send_is_err = 1;
            t->blocked = AIO_BLK_READY;
            return;
        }
        while (t->io_off < t->io_len) {
            ssize_t n = send(f->fd, t->io_buf + t->io_off, (size_t)(t->io_len - t->io_off), 0);
            if (n > 0) {
                t->io_off += (int)n;
            } else if (n == 0) {
                free(t->io_buf); t->io_buf = NULL;
                t->send_val = blaze_make_error("RuntimeError: connection closed on write");
                t->send_is_err = 1;
                t->blocked = AIO_BLK_READY;
                return;
            } else if (errno == EAGAIN || errno == EWOULDBLOCK) {
                return;
            } else {
                free(t->io_buf); t->io_buf = NULL;
                t->send_val = blaze_make_error(strerror(errno));
                t->send_is_err = 1;
                t->blocked = AIO_BLK_READY;
                return;
            }
        }
        t->send_val = val_int(t->io_len);
        t->send_is_err = 0;
        free(t->io_buf); t->io_buf = NULL; t->io_len = 0; t->io_off = 0;
        t->blocked = AIO_BLK_READY;
    }
}

static int blaze_aio_is_io(BlazeAioBlkKind k) {
    return k == AIO_BLK_ACCEPT || k == AIO_BLK_CONNECT || k == AIO_BLK_READ || k == AIO_BLK_READ_ALL || k == AIO_BLK_WRITE;
}

static void blaze_aio_poll_io(BlazeAioLoop* L, int timeout_ms) {
    int n = 0;
    for (int ai = 0; ai < L->active_len; ai++) {
        int i = L->active[ai];
        BlazeAioTask* t = &L->tasks[i];
        if (t->done || !blaze_aio_is_io(t->blocked)) continue;
        int fd = -1;
        short ev = 0;
        if (t->blocked == AIO_BLK_CONNECT) { fd = t->conn_fd; ev = POLLOUT; }
        else {
            BlazeAioFd* f = blaze_loop_get_fd(L, t->handle);
            if (!f) { blaze_aio_try_io(L, i); continue; }
            fd = f->fd;
            ev = (t->blocked == AIO_BLK_WRITE) ? POLLOUT : POLLIN;
        }
        if (n >= L->pfd_cap) {
            L->pfd_cap = L->pfd_cap ? L->pfd_cap * 2 : 32;
            L->pfds = realloc(L->pfds, sizeof(struct pollfd) * (size_t)L->pfd_cap);
            L->tmap = realloc(L->tmap, sizeof(int) * (size_t)L->pfd_cap);
        }
        L->pfds[n].fd = fd;
        L->pfds[n].events = ev;
        L->pfds[n].revents = 0;
        L->tmap[n] = i;
        n++;
    }
    if (n > 0) {
        int rc = poll(L->pfds, (nfds_t)n, timeout_ms);
        if (rc > 0) {
            for (int i = 0; i < n; i++) {
                if (L->pfds[i].revents != 0) blaze_aio_try_io(L, L->tmap[i]);
            }
        }
    } else if (timeout_ms > 0) {
        struct timespec req = { timeout_ms / 1000, (timeout_ms % 1000) * 1000000L };
        nanosleep(&req, NULL);
    }
}

static Value blaze_aio_marker(BlazeAioReqKind kind, long long id, long long arg, double sec, Value val) {
    Value obj = val_object("__aio_req");
    val_setprop(obj, "kind", val_int((long long)kind));
    val_setprop(obj, "id", val_int(id));
    val_setprop(obj, "arg", val_int(arg));
    val_setprop(obj, "sec", val_float(sec));
    val_setprop(obj, "val", val);
    return obj;
}

static long long blaze_chan_id_of(Value v) {
    if (v.type == VAL_INT) return v.int_val;
    if (v.type == VAL_OBJECT && v.obj_ptr && strcmp(v.obj_ptr->class_name, "__chan") == 0) {
        Value iv = val_getprop(v, "id");
        long long id = iv.int_val;
        blaze_release(iv);
        return id;
    }
    blaze_fail("TypeError: expected aio channel");
    return -1;
}

static void blaze_aio_interpret_req(BlazeAioLoop* L, int idx, Value req_val) {
    if (req_val.type == VAL_CORO) {
        int cid = blaze_loop_add_task(L, req_val);
        BlazeAioTask* t = &L->tasks[idx];
        t->wait_ids = malloc(sizeof(int));
        t->wait_ids[0] = cid;
        t->wait_count = 1;
        t->wants_list = 0;
        t->blocked = AIO_BLK_TASKS;
        return;
    }
    BlazeAioTask* t = &L->tasks[idx];
    if (req_val.type != VAL_OBJECT || !req_val.obj_ptr || strcmp(req_val.obj_ptr->class_name, "__aio_req") != 0) {
        blaze_fail("TypeError: cannot await non-coroutine value");
    }
    Value kv = val_getprop(req_val, "kind");
    Value idv = val_getprop(req_val, "id");
    Value argv = val_getprop(req_val, "arg");
    Value secv = val_getprop(req_val, "sec");
    Value vv = val_getprop(req_val, "val");
    BlazeAioReqKind kind = (BlazeAioReqKind)kv.int_val;
    blaze_release(kv);

    if (kind == AIO_REQ_SLEEP) {
        long long ms = secv.float_val > 0 ? (long long)(secv.float_val * 1000.0) : 0;
        t->wake_ms = blaze_now_ms() + ms;
        t->blocked = AIO_BLK_SLEEP;
    } else if (kind == AIO_REQ_TASK) {
        t->wait_ids = malloc(sizeof(int));
        t->wait_ids[0] = (int)idv.int_val;
        t->wait_count = 1;
        t->wants_list = 0;
        t->blocked = AIO_BLK_TASKS;
    } else if (kind == AIO_REQ_GATHER && vv.type == VAL_LIST && vv.list_ptr) {
        int n = vv.list_ptr->length;
        t->wait_ids = n > 0 ? malloc(sizeof(int) * (size_t)n) : NULL;
        t->wait_count = n;
        t->wants_list = 1;
        for (int i = 0; i < n; i++) t->wait_ids[i] = (int)vv.list_ptr->items[i].int_val;
        t->blocked = AIO_BLK_TASKS;
    } else if (kind == AIO_REQ_TCP_ACCEPT) {
        t->handle = idv.int_val;
        t->blocked = AIO_BLK_ACCEPT;
        blaze_aio_try_io(L, idx);
    } else if (kind == AIO_REQ_TCP_CONNECT) {
        const char* host = (vv.type == VAL_STR && vv.str_ptr) ? vv.str_ptr->data : "127.0.0.1";
        struct sockaddr_in sa4;
        memset(&sa4, 0, sizeof(sa4));
        if (inet_pton(AF_INET, host, &sa4.sin_addr) == 1) {
            sa4.sin_family = AF_INET;
            sa4.sin_port = htons((uint16_t)argv.int_val);
            int fd = socket(AF_INET, SOCK_STREAM, 0);
            if (fd < 0) {
                t->send_val = blaze_make_error(strerror(errno));
                t->send_is_err = 1;
                t->blocked = AIO_BLK_READY;
            } else {
                blaze_set_nonblock(fd);
                int crc = connect(fd, (struct sockaddr*)&sa4, sizeof(sa4));
                if (crc == 0) {
                    long long hid = blaze_loop_alloc_fd(L, fd, 0);
                    t->send_val = val_int(hid);
                    t->send_is_err = 0;
                    t->blocked = AIO_BLK_READY;
                } else if (errno == EINPROGRESS) {
                    t->conn_fd = fd;
                    t->blocked = AIO_BLK_CONNECT;
                } else {
                    close(fd);
                    t->send_val = blaze_make_error(strerror(errno));
                    t->send_is_err = 1;
                    t->blocked = AIO_BLK_READY;
                }
            }
        } else {
            char port_s[16];
            snprintf(port_s, sizeof(port_s), "%lld", argv.int_val);
            struct addrinfo hints, *res = NULL;
            memset(&hints, 0, sizeof(hints));
            hints.ai_family = AF_UNSPEC;
            hints.ai_socktype = SOCK_STREAM;
            int rc = getaddrinfo(host, port_s, &hints, &res);
            if (rc != 0 || !res) {
                t->send_val = blaze_make_error(gai_strerror(rc));
                t->send_is_err = 1;
                t->blocked = AIO_BLK_READY;
            } else {
                int fd = socket(res->ai_family, res->ai_socktype, res->ai_protocol);
                if (fd < 0) {
                    freeaddrinfo(res);
                    t->send_val = blaze_make_error(strerror(errno));
                    t->send_is_err = 1;
                    t->blocked = AIO_BLK_READY;
                } else {
                    blaze_set_nonblock(fd);
                    int crc = connect(fd, res->ai_addr, res->ai_addrlen);
                    freeaddrinfo(res);
                    if (crc == 0) {
                        long long hid = blaze_loop_alloc_fd(L, fd, 0);
                        t->send_val = val_int(hid);
                        t->send_is_err = 0;
                        t->blocked = AIO_BLK_READY;
                    } else if (errno == EINPROGRESS) {
                        t->conn_fd = fd;
                        t->blocked = AIO_BLK_CONNECT;
                    } else {
                        close(fd);
                        t->send_val = blaze_make_error(strerror(errno));
                        t->send_is_err = 1;
                        t->blocked = AIO_BLK_READY;
                    }
                }
            }
        }
    } else if (kind == AIO_REQ_TCP_READ) {
        t->handle = idv.int_val;
        t->io_cap = (int)argv.int_val;
        t->blocked = AIO_BLK_READ;
        blaze_aio_try_io(L, idx);
    } else if (kind == AIO_REQ_TCP_READ_ALL) {
        t->handle = idv.int_val;
        t->io_buf = NULL; t->io_len = 0; t->io_cap = 0;
        t->blocked = AIO_BLK_READ_ALL;
        blaze_aio_try_io(L, idx);
    } else if (kind == AIO_REQ_TCP_WRITE) {
        t->handle = idv.int_val;
        if (vv.type == VAL_STR && vv.str_ptr) {
            int n = (int)strlen(vv.str_ptr->data);
            t->io_buf = malloc((size_t)n + 1);
            memcpy(t->io_buf, vv.str_ptr->data, (size_t)n);
            t->io_len = n;
        } else if (vv.type == VAL_BYTES && vv.bytes_ptr) {
            int n = vv.bytes_ptr->length;
            t->io_buf = malloc((size_t)n + 1);
            if (n > 0) memcpy(t->io_buf, vv.bytes_ptr->data, (size_t)n);
            t->io_len = n;
        } else {
            t->io_buf = NULL; t->io_len = 0;
        }
        t->io_off = 0;
        t->blocked = AIO_BLK_WRITE;
        blaze_aio_try_io(L, idx);
    } else if (kind == AIO_REQ_CHAN_SEND) {
        t->chan_id = idv.int_val;
        blaze_release(t->chan_val);
        t->chan_val = blaze_retain(vv);
        t->blocked = AIO_BLK_CHAN_SEND;
    } else if (kind == AIO_REQ_CHAN_RECV) {
        t->chan_id = idv.int_val;
        t->blocked = AIO_BLK_CHAN_RECV;
    }
    blaze_release(idv);
    blaze_release(argv);
    blaze_release(secv);
    blaze_release(vv);
}

static int blaze_aio_task_runnable(BlazeAioLoop* L, int i, long long now_ms) {
    BlazeAioTask* t = &L->tasks[i];
    if (t->done) return 0;
    if (t->blocked == AIO_BLK_READY) return 1;
    if (t->blocked == AIO_BLK_SLEEP) return now_ms >= t->wake_ms;
    if (t->blocked == AIO_BLK_TASKS) {
        for (int k = 0; k < t->wait_count; k++) {
            if (!L->tasks[t->wait_ids[k]].done) return 0;
        }
        return 1;
    }
    if (t->blocked == AIO_BLK_CHAN_SEND) {
        if (t->chan_id < 0 || t->chan_id >= L->chan_cap || !L->chans[t->chan_id].used) return 1;
        BlazeAioChan* c = &L->chans[t->chan_id];
        return c->closed || c->len < c->capacity;
    }
    if (t->blocked == AIO_BLK_CHAN_RECV) {
        if (t->chan_id < 0 || t->chan_id >= L->chan_cap || !L->chans[t->chan_id].used) return 1;
        BlazeAioChan* c = &L->chans[t->chan_id];
        return c->closed || c->len > 0;
    }
    return 0;
}

Value blaze_aio_run(Value root_coro) {
    if (root_coro.type != VAL_CORO || !root_coro.coro_ptr) blaze_fail("TypeError: aio.run() requires a coroutine");
    if (blaze_active_loop) blaze_fail("RuntimeError: aio.run() cannot nest inside an active event loop");
    BlazeAioLoop loop;
    memset(&loop, 0, sizeof(loop));
    blaze_active_loop = &loop;
    int root = blaze_loop_add_task(&loop, root_coro);

    while (!loop.tasks[root].done) {
        blaze_aio_poll_io(&loop, 0);
        long long now_ms = blaze_now_ms();
        if (loop.active_len > loop.ready_cap) {
            loop.ready_cap = loop.active_len * 2;
            loop.ready = realloc(loop.ready, sizeof(int) * (size_t)loop.ready_cap);
        }
        int* ready = loop.ready;
        int rlen = 0;
        for (int ai = 0; ai < loop.active_len; ai++) {
            int i = loop.active[ai];
            if (blaze_aio_task_runnable(&loop, i, now_ms)) ready[rlen++] = i;
        }
        if (rlen == 0) {
            int has_io = 0;
            long long soonest = -1;
            for (int ai = 0; ai < loop.active_len; ai++) {
                BlazeAioTask* t = &loop.tasks[loop.active[ai]];
                if (t->done) continue;
                if (blaze_aio_is_io(t->blocked)) has_io = 1;
                if (t->blocked == AIO_BLK_SLEEP && (soonest < 0 || t->wake_ms < soonest)) soonest = t->wake_ms;
            }
            if (!has_io && soonest < 0) {
                blaze_active_loop = NULL;
                for (int i = 0; i < loop.task_len; i++) {
                    if (loop.tasks[i].done && loop.tasks[i].has_err) {
                        Value e = blaze_retain(loop.tasks[i].result);
                        blaze_throw(e);
                    }
                }
                blaze_fail("RuntimeError: aio.run(): every task is blocked forever");
            }
            int wait_ms = (soonest < 0) ? -1 : (soonest > now_ms ? (int)(soonest - now_ms) : 0);
            blaze_aio_poll_io(&loop, wait_ms);
            continue;
        }
        for (int ri = 0; ri < rlen; ri++) {
            int idx = ready[ri];
            BlazeAioTask* t = &loop.tasks[idx];
            Value send = val_nil();
            int is_err = 0;
            if (t->blocked == AIO_BLK_TASKS) {
                if (t->wants_list) {
                    send = val_list();
                    for (int k = 0; k < t->wait_count; k++) {
                        BlazeAioTask* child = &loop.tasks[t->wait_ids[k]];
                        if (child->has_err && !is_err) {
                            blaze_release(send);
                            send = blaze_retain(child->result);
                            is_err = 1;
                            break;
                        }
                        list_append(&send, blaze_retain(child->result));
                    }
                } else if (t->wait_count > 0) {
                    BlazeAioTask* child = &loop.tasks[t->wait_ids[0]];
                    send = blaze_retain(child->result);
                    is_err = child->has_err;
                }
                free(t->wait_ids); t->wait_ids = NULL; t->wait_count = 0;
            } else if (t->blocked == AIO_BLK_CHAN_SEND) {
                BlazeAioChan* c = (t->chan_id >= 0 && t->chan_id < loop.chan_cap && loop.chans[t->chan_id].used) ? &loop.chans[t->chan_id] : NULL;
                if (!c || c->closed) { send = blaze_make_error("ValueError: send on closed channel"); is_err = 1; }
                else if (c->len < c->capacity) {
                    if (c->len >= c->cap) {
                        size_t ncap = c->cap ? c->cap * 2 : 8;
                        Value* narr = malloc(sizeof(Value) * ncap);
                        for (size_t k = 0; k < c->len; k++) narr[k] = c->items[(c->head + k) % c->cap];
                        free(c->items); c->items = narr; c->head = 0; c->cap = ncap;
                    }
                    c->items[(c->head + c->len) % c->cap] = blaze_retain(t->chan_val);
                    c->len++;
                    blaze_release(t->chan_val); t->chan_val = val_nil();
                } else {
                    continue;
                }
            } else if (t->blocked == AIO_BLK_CHAN_RECV) {
                BlazeAioChan* c = (t->chan_id >= 0 && t->chan_id < loop.chan_cap && loop.chans[t->chan_id].used) ? &loop.chans[t->chan_id] : NULL;
                if (!c) { send = blaze_make_error("ValueError: unknown channel"); is_err = 1; }
                else if (c->len > 0) {
                    send = c->items[c->head];
                    c->head = (c->head + 1) % c->cap;
                    c->len--;
                } else if (c->closed) {
                    send = val_nil();
                } else {
                    continue;
                }
            } else {
                send = t->send_val;
                t->send_val = val_nil();
                is_err = t->send_is_err;
                t->send_is_err = 0;
            }
            t->blocked = AIO_BLK_READY;
            struct BlazeCoro* coro = t->coro.coro_ptr;
            BlazeAioReq req;
            memset(&req, 0, sizeof(req));
            int status = coro->step(coro, is_err, send, &req);
            blaze_release(send);
            if (status == BLAZE_STEP_DONE || status == BLAZE_STEP_ERR) {
                loop.tasks[idx].done = 1;
                loop.tasks[idx].has_err = (status == BLAZE_STEP_ERR);
                loop.tasks[idx].result = blaze_retain(
                    status == BLAZE_STEP_DONE ? coro->result : coro->error
                );
                /* Release completed coroutine frame and locals immediately instead of pinning until aio.run() returns. */
                blaze_release(loop.tasks[idx].coro);
                loop.tasks[idx].coro = val_nil();
                blaze_release(loop.tasks[idx].chan_val);
                loop.tasks[idx].chan_val = val_nil();
                blaze_release(loop.tasks[idx].send_val);
                loop.tasks[idx].send_val = val_nil();
                free(loop.tasks[idx].io_buf);
                loop.tasks[idx].io_buf = NULL;
                blaze_loop_deactivate(&loop, idx);
            } else {
                blaze_aio_interpret_req(&loop, idx, req.val);
                blaze_release(req.val);
            }
            if (loop.tasks[root].done) break;
        }
    }

    Value out = blaze_retain(loop.tasks[root].result);
    int out_err = loop.tasks[root].has_err;
    free(loop.active);
    free(loop.ready);
    free(loop.pfds);
    free(loop.tmap);
    for (int i = 0; i < loop.task_len; i++) {
        free(loop.tasks[i].wait_ids);
        free(loop.tasks[i].io_buf);
        if (loop.tasks[i].conn_fd >= 0) close(loop.tasks[i].conn_fd);
        blaze_release(loop.tasks[i].coro);
        blaze_release(loop.tasks[i].chan_val);
        blaze_release(loop.tasks[i].send_val);
        blaze_release(loop.tasks[i].result);
    }
    free(loop.tasks);
    for (int i = 0; i < loop.fd_cap; i++) if (loop.fds[i].used) close(loop.fds[i].fd);
    free(loop.fds);
    for (int i = 0; i < loop.chan_cap; i++) {
        if (loop.chans[i].used) {
            for (size_t k = 0; k < loop.chans[i].len; k++) {
                blaze_release(loop.chans[i].items[(loop.chans[i].head + k) % loop.chans[i].cap]);
            }
            free(loop.chans[i].items);
        }
    }
    free(loop.chans);
    blaze_active_loop = NULL;
    if (out_err) blaze_throw(out);
    return out;
}

Value blaze_mod_aio_call(const char* name, int argc, Value* argv) {
    if (strcmp(name, "run") == 0 && argc == 1) return blaze_aio_run(argv[0]);
    if (strcmp(name, "sleep") == 0 && argc == 1) {
        double s = (argv[0].type == VAL_INT) ? (double)argv[0].int_val : (argv[0].type == VAL_FLOAT ? argv[0].float_val : 0.0);
        return blaze_aio_marker(AIO_REQ_SLEEP, 0, 0, s, val_nil());
    }
    if (strcmp(name, "spawn") == 0 && argc == 1) {
        if (!blaze_active_loop) blaze_fail("RuntimeError: aio.spawn() needs a running loop");
        if (argv[0].type != VAL_CORO) blaze_fail("TypeError: aio.spawn() requires a coroutine");
        int tid = blaze_loop_add_task(blaze_active_loop, argv[0]);
        return blaze_aio_marker(AIO_REQ_TASK, tid, 0, 0.0, val_nil());
    }
    if (strcmp(name, "gather") == 0) {
        if (!blaze_active_loop) blaze_fail("RuntimeError: aio.gather() needs a running loop");
        Value ids = val_list();
        for (int i = 0; i < argc; i++) {
            if (argv[i].type == VAL_CORO) {
                list_append(&ids, val_int(blaze_loop_add_task(blaze_active_loop, argv[i])));
            } else if (argv[i].type == VAL_OBJECT && argv[i].obj_ptr && strcmp(argv[i].obj_ptr->class_name, "__aio_req") == 0) {
                list_append(&ids, val_getprop(argv[i], "id"));
            } else {
                blaze_release(ids);
                blaze_fail("TypeError: aio.gather() takes coroutines or spawned tasks");
            }
        }
        Value marker = blaze_aio_marker(AIO_REQ_GATHER, 0, 0, 0.0, ids);
        blaze_release(ids);
        return marker;
    }
    if (strcmp(name, "channel") == 0 && argc <= 1) {
        if (!blaze_active_loop) blaze_fail("RuntimeError: aio.channel() needs a running loop");
        size_t cap = (argc == 1 && argv[0].type == VAL_INT && argv[0].int_val > 0) ? (size_t)argv[0].int_val : (size_t)SIZE_MAX;
        BlazeAioLoop* L = blaze_active_loop;
        int cid = -1;
        for (int i = 1; i < L->chan_cap; i++) if (!L->chans[i].used) { cid = i; break; }
        if (cid < 0) {
            int old = L->chan_cap;
            int nc = old ? old * 2 : 16;
            L->chans = realloc(L->chans, sizeof(BlazeAioChan) * (size_t)nc);
            for (int i = old; i < nc; i++) L->chans[i].used = 0;
            cid = old ? old : 1;
            L->chan_cap = nc;
        }
        memset(&L->chans[cid], 0, sizeof(BlazeAioChan));
        L->chans[cid].used = 1;
        L->chans[cid].capacity = cap;
        Value ch = val_object("__chan");
        val_setprop(ch, "id", val_int(cid));
        return ch;
    }
    if ((strcmp(name, "send") == 0 || strcmp(name, "chan_send") == 0) && argc == 2) {
        long long cid = blaze_chan_id_of(argv[0]);
        return blaze_aio_marker(AIO_REQ_CHAN_SEND, cid, 0, 0.0, argv[1]);
    }
    if ((strcmp(name, "recv") == 0 || strcmp(name, "chan_recv") == 0) && argc == 1) {
        long long cid = blaze_chan_id_of(argv[0]);
        return blaze_aio_marker(AIO_REQ_CHAN_RECV, cid, 0, 0.0, val_nil());
    }
    if (strcmp(name, "try_recv") == 0 && argc == 1) {
        if (!blaze_active_loop) blaze_fail("RuntimeError: aio.try_recv() needs a running loop");
        long long cid = blaze_chan_id_of(argv[0]);
        BlazeAioChan* c = (cid >= 0 && cid < blaze_active_loop->chan_cap && blaze_active_loop->chans[cid].used)
            ? &blaze_active_loop->chans[cid]
            : NULL;
        if (c && c->len > 0) {
            Value out = c->items[c->head];
            c->head = (c->head + 1) % c->cap;
            c->len--;
            return out;
        }
        return val_nil();
    }
    if ((strcmp(name, "close") == 0 || strcmp(name, "chan_close") == 0) && argc == 1) {
        if (!blaze_active_loop) blaze_fail("RuntimeError: channel.close() needs a running loop");
        long long cid = blaze_chan_id_of(argv[0]);
        if (cid >= 0 && cid < blaze_active_loop->chan_cap && blaze_active_loop->chans[cid].used) {
            blaze_active_loop->chans[cid].closed = 1;
        }
        return val_nil();
    }
    if (strcmp(name, "tcp_listen") == 0 && (argc == 1 || argc == 2)) {
        if (!blaze_active_loop) blaze_fail("RuntimeError: aio.tcp_listen() needs a running loop");
        int port = 0;
        const char* host = "127.0.0.1";
        if (argc == 1 && argv[0].type == VAL_INT) port = (int)argv[0].int_val;
        else if (argc == 2 && argv[0].type == VAL_INT && argv[1].type == VAL_STR) { port = (int)argv[0].int_val; host = argv[1].str_ptr->data; }
        else if (argc == 2 && argv[0].type == VAL_STR && argv[1].type == VAL_INT) { host = argv[0].str_ptr->data; port = (int)argv[1].int_val; }
        else blaze_fail("TypeError: aio.tcp_listen() expects (port, [host])");
        int fd = socket(AF_INET, SOCK_STREAM, 0);
        if (fd < 0) blaze_fail(strerror(errno));
        int yes = 1;
        setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &yes, sizeof(yes));
        struct sockaddr_in sa;
        memset(&sa, 0, sizeof(sa));
        sa.sin_family = AF_INET;
        sa.sin_port = htons((uint16_t)port);
        if (inet_pton(AF_INET, host, &sa.sin_addr) != 1) { close(fd); blaze_fail("ValueError: invalid bind IPv4 address"); }
        if (bind(fd, (struct sockaddr*)&sa, sizeof(sa)) < 0) { close(fd); blaze_fail(strerror(errno)); }
        if (listen(fd, 128) < 0) { close(fd); blaze_fail(strerror(errno)); }
        blaze_set_nonblock(fd);
        return val_int(blaze_loop_alloc_fd(blaze_active_loop, fd, 1));
    }
    if (strcmp(name, "local_address") == 0 && argc == 1 && argv[0].type == VAL_INT) {
        if (!blaze_active_loop) blaze_fail("RuntimeError: aio.local_address() needs a running loop");
        BlazeAioFd* f = blaze_loop_get_fd(blaze_active_loop, argv[0].int_val);
        if (!f) blaze_fail("ValueError: no such aio socket or listener");
        struct sockaddr_in sa;
        socklen_t len = sizeof(sa);
        if (getsockname(f->fd, (struct sockaddr*)&sa, &len) < 0) blaze_fail(strerror(errno));
        char ip[INET_ADDRSTRLEN];
        inet_ntop(AF_INET, &sa.sin_addr, ip, sizeof(ip));
        char out[64];
        snprintf(out, sizeof(out), "%s:%u", ip, (unsigned)ntohs(sa.sin_port));
        return val_str(out);
    }
    if (strcmp(name, "tcp_accept") == 0 && argc == 1 && argv[0].type == VAL_INT) {
        return blaze_aio_marker(AIO_REQ_TCP_ACCEPT, argv[0].int_val, 0, 0.0, val_nil());
    }
    if (strcmp(name, "tcp_connect") == 0 && argc == 2 && argv[0].type == VAL_STR && argv[1].type == VAL_INT) {
        return blaze_aio_marker(AIO_REQ_TCP_CONNECT, 0, argv[1].int_val, 0.0, argv[0]);
    }
    if (strcmp(name, "tcp_read") == 0 && argc == 2 && argv[0].type == VAL_INT && argv[1].type == VAL_INT) {
        return blaze_aio_marker(AIO_REQ_TCP_READ, argv[0].int_val, argv[1].int_val, 0.0, val_nil());
    }
    if (strcmp(name, "tcp_read_all") == 0 && argc == 1 && argv[0].type == VAL_INT) {
        return blaze_aio_marker(AIO_REQ_TCP_READ_ALL, argv[0].int_val, 0, 0.0, val_nil());
    }
    if (strcmp(name, "tcp_write") == 0 && argc == 2 && argv[0].type == VAL_INT) {
        return blaze_aio_marker(AIO_REQ_TCP_WRITE, argv[0].int_val, 0, 0.0, argv[1]);
    }
    if (strcmp(name, "tcp_close") == 0 && argc == 1 && argv[0].type == VAL_INT) {
        if (!blaze_active_loop) blaze_fail("RuntimeError: aio.tcp_close() needs a running loop");
        BlazeAioFd* f = blaze_loop_get_fd(blaze_active_loop, argv[0].int_val);
        if (!f) return val_bool(0);
        close(f->fd);
        f->used = 0;
        return val_bool(1);
    }
    blaze_fail("AttributeError: unknown aio function");
    return val_nil();
}

Value blaze_chan_method(Value ch, const char* name, int argc, Value* argv) {
    if (strcmp(name, "send") == 0 && argc == 1) {
        Value args[2] = { ch, argv[0] };
        return blaze_mod_aio_call("send", 2, args);
    }
    if (strcmp(name, "recv") == 0 && argc == 0) {
        Value args[1] = { ch };
        return blaze_mod_aio_call("recv", 1, args);
    }
    if (strcmp(name, "close") == 0 && argc == 0) {
        Value args[1] = { ch };
        return blaze_mod_aio_call("close", 1, args);
    }
    blaze_fail("AttributeError: unknown Channel method");
    return val_nil();
}
"#;


