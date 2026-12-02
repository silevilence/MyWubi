// This executable lives in the APK native library directory. A vendor crash
// terminates only the pipe worker, never the keyboard or the settings process.
#include <dlfcn.h>
#include <errno.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/prctl.h>
#include <signal.h>
#include <unistd.h>

static _Atomic uint64_t batches;

static void count_batch(int level, const char *message, void *unused) {
    (void)level;
    (void)unused;
    if (strstr(message, "profile-op OPBATCH|") && strstr(message, "n-ops ") &&
        !strstr(message, "n-ops 0|")) {
        atomic_fetch_add(&batches, 1);
    }
}

static uint64_t completed_batches(void) { return atomic_load(&batches); }

int main(void) {
    prctl(PR_SET_PDEATHSIG, SIGKILL);
    if (getppid() == 1) return 1;
    void *base = dlopen("libggml-base.so", RTLD_NOW);
    void *hex = dlopen("libggml-hexagon.so", RTLD_NOW);
    void *engine = dlopen("libmywubi_android.so", RTLD_NOW);
    if (!base || !hex || !engine) return 2;
    void (*set_log)(void (*)(int, const char *, void *), void *) = dlsym(base, "ggml_log_set");
    void *(*registry)(void) = dlsym(hex, "ggml_backend_hexagon_reg");
    int (*run)(void *, uint64_t (*)(void)) = dlsym(engine, "mywubi_hexagon_worker");
    int (*init_driver)(void) = dlsym(hex, "htpdrv_init");
    int (*get_arch)(int, int *) = dlsym(hex, "htpdrv_get_arch");
    if (!set_log || !registry || !run || !init_driver || !get_arch) return 3;
    set_log(count_batch, NULL);
    if (init_driver() != 0) return 4;
    // b11429 otherwise guesses v73 when the system refuses the FastRPC query.
    int arch = 0;
    errno = 0;
    int status = get_arch(3 /* CDSP */, &arch);
    if (status && (errno == EACCES || errno == EPERM)) {
        puts("HEXAGON_ACCESS");
        return 5;
    }
    if (!status && arch != 81) return 6;
    void *reg = registry();
    if (!reg) return 7;
    puts("READY");
    fflush(stdout);
    return run(reg, completed_batches);
}
