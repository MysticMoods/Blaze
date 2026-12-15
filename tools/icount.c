// Count the user-space instructions a program executes, by single-stepping
// every thread with ptrace. Deterministic, unlike wall or CPU time, so it can
// compare two builds on a busy machine -- and needs no perf, which a
// perf_event_paranoid setting can forbid. Driven by tools/icount.py.
//
//     icount <program> [args...]     -> prints the count on stderr
//
// With ICOUNT_PROFILE=<file>, also writes "address count" for every
// instruction address executed, for addr2line to map to source lines.
// About a million times slower than running the program: give it small
// inputs. Linux only.
#define _GNU_SOURCE
#include <errno.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/ptrace.h>
#include <sys/user.h>
#include <sys/wait.h>
#include <unistd.h>

#define TABLE (1 << 22)
static unsigned long long keys[TABLE], counts[TABLE];
static void record(unsigned long long rip) {
    unsigned long long h = (rip * 0x9E3779B97F4A7C15ull) >> 42;
    while (keys[h] && keys[h] != rip) h = (h + 1) & (TABLE - 1);
    keys[h] = rip;
    counts[h]++;
}

int main(int argc, char **argv) {
    if (argc < 2) {
        fprintf(stderr, "usage: icount program [args...]\n");
        return 2;
    }
    pid_t child = fork();
    if (child == 0) {
        ptrace(PTRACE_TRACEME, 0, 0, 0);
        execvp(argv[1], argv + 1);
        perror("execvp");
        _exit(127);
    }
    int status;
    waitpid(child, &status, 0); // stopped at exec
    ptrace(PTRACE_SETOPTIONS, child, 0, PTRACE_O_TRACECLONE | PTRACE_O_EXITKILL);
    ptrace(PTRACE_SINGLESTEP, child, 0, 0);

    unsigned long long steps = 0;
    const char *profile = getenv("ICOUNT_PROFILE");
    int live = 1, code = 0;
    while (live > 0) {
        pid_t tid = waitpid(-1, &status, __WALL);
        if (tid < 0) {
            if (errno == EINTR) continue;
            break;
        }
        if (WIFEXITED(status) || WIFSIGNALED(status)) {
            if (tid == child) code = WIFEXITED(status) ? WEXITSTATUS(status) : 128;
            live--;
            continue;
        }
        if (!WIFSTOPPED(status)) continue;
        int sig = WSTOPSIG(status);
        int event = status >> 16;
        int deliver = 0;
        if (event == PTRACE_EVENT_CLONE) {
            live++; // the new thread starts stopped and is stepped when it reports
        } else if (sig == SIGTRAP) {
            steps++;
            if (profile) {
                struct user_regs_struct regs;
                if (ptrace(PTRACE_GETREGS, tid, 0, &regs) == 0) record(regs.rip);
            }
        } else if (sig != SIGSTOP) {
            deliver = sig;
        }
        ptrace(PTRACE_SINGLESTEP, tid, 0, deliver);
    }
    if (profile) {
        FILE *out = fopen(profile, "w");
        for (int i = 0; i < TABLE; i++)
            if (keys[i]) fprintf(out, "%llx %llu\n", keys[i], counts[i]);
        fclose(out);
    }
    fprintf(stderr, "%llu\n", steps);
    return code;
}
