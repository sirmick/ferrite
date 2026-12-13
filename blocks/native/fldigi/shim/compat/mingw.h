#pragma once
/* fldigi's desktop compatibility layer is absent from the modem subset.
 * Use MinGW's native POSIX headers for the routines these modems need. */
#ifdef __MINGW32__
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <timeapi.h>
#include <sys/time.h>
using suseconds_t = decltype(timeval::tv_usec);
#endif
