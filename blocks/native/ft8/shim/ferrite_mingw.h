#pragma once
#include <string.h>

/* MinGW lacks POSIX stpcpy. Return the destination's terminating NUL. */
static inline char *ferrite_stpcpy(char *dst, const char *src) {
    size_t len = strlen(src);
    memcpy(dst, src, len + 1);
    return dst + len;
}
#define stpcpy ferrite_stpcpy
