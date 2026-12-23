/* Gate A: LoadLibrary + hs_init + snapper_pandoc_parse smoke (real C ABI). */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <windows.h>

typedef void (*HsInitFn)(int *argc, char ***argv);
typedef void (*ReadyFn)(void);
typedef char *(*ParseFn)(const char *format, const char *input, char **err_out);
typedef void (*FreeFn)(char *ptr);
typedef void (*HsExitFn)(void);

/* The RTS has threads and exit handlers in the DLL. Stop it before the code
 * goes away, on every way out. */
static int finish(HMODULE h, HsExitFn hs_exit, int code) {
  if (hs_exit)
    hs_exit();
  FreeLibrary(h);
  return code;
}

int main(int argc, char **argv) {
  const char *path = argc > 1 ? argv[1] : "snapper_pandoc.dll";
  HMODULE h = LoadLibraryA(path);
  if (!h) {
    fprintf(stderr, "LoadLibrary failed path=%s err=%lu\n", path,
            (unsigned long)GetLastError());
    return 2;
  }
  HsInitFn hs_init = (HsInitFn)GetProcAddress(h, "hs_init");
  HsExitFn hs_exit = (HsExitFn)GetProcAddress(h, "hs_exit");
  ReadyFn ready = (ReadyFn)GetProcAddress(h, "snapper_pandoc_hs_ready");
  ParseFn parse = (ParseFn)GetProcAddress(h, "snapper_pandoc_parse");
  FreeFn freef = (FreeFn)GetProcAddress(h, "snapper_pandoc_free");
  if (!parse || !freef) {
    fprintf(stderr, "missing parse/free\n");
    return finish(h, NULL, 1);
  }
  if (hs_init && !hs_exit) {
    fprintf(stderr, "hs_init without hs_exit\n");
    return finish(h, NULL, 1);
  }
  if (hs_init) {
    /* NULL,NULL is the GHC embedding contract; avoids argv lifetime issues. */
    hs_init(NULL, NULL);
  }
  if (ready)
    ready();
  char *err = NULL;
  char *json = parse("markdown", "# Title\n\nHello world.\n", &err);
  if (!json) {
    fprintf(stderr, "parse failed: %s\n", err ? err : "(null)");
    if (err)
      freef(err);
    return finish(h, hs_exit, 3);
  }
  /* Expect pandoc JSON with Title somewhere. */
  if (strstr(json, "Title") == NULL) {
    fprintf(stderr, "json missing Title: %.200s\n", json);
    freef(json);
    return finish(h, hs_exit, 4);
  }
  printf("chk_parse OK (%zu bytes)\n", strlen(json));
  freef(json);
  return finish(h, hs_exit, 0);
}
