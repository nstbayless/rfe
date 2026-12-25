/* libretro's log callback is printf-style, and stable Rust cannot define C-variadic functions. */
#include <stdarg.h>
#include <stdio.h>

void zanzodo_log_line(int level, const char *line);

void zanzodo_log(int level, const char *fmt, ...)
{
   char line[4096];
   va_list ap;
   if (!fmt)
      return;
   va_start(ap, fmt);
   vsnprintf(line, sizeof(line), fmt, ap);
   va_end(ap);
   zanzodo_log_line(level, line);
}
