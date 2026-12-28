/* librfe_helper.so: a program, though named as a library, as Android lets apps run programs only from
 * their libraries' folder. It runs rfe's processes that help it (src/cores.rs, program), by loading
 * librfe.so beside it. */
#include <dlfcn.h>
#include <limits.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

int main(int argc, char **argv)
{
    char path[PATH_MAX];
    ssize_t n = readlink("/proc/self/exe", path, sizeof path - 16);
    char *slash = n > 0 ? memchr(path, '/', (size_t)n) : NULL;
    if (!slash)
        return 127;
    path[n] = '\0';
    strcpy(strrchr(path, '/') + 1, "librfe.so");
    void *rfe = dlopen(path, RTLD_NOW);
    if (!rfe) {
        fprintf(stderr, "rfe: %s\n", dlerror());
        return 127;
    }
    int (*run)(int, char **) = (int (*)(int, char **))dlsym(rfe, "rfe_helper_main");
    if (!run) {
        fprintf(stderr, "rfe: %s\n", dlerror());
        return 127;
    }
    return run(argc, argv);
}
