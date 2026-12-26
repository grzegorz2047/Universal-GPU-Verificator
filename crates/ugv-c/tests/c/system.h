/* What C11 does not have, or not everywhere: threads, a lock, and a clock. */
#ifndef SYSTEM_H
#define SYSTEM_H

#ifdef _WIN32
#ifndef _CRT_SECURE_NO_WARNINGS
#define _CRT_SECURE_NO_WARNINGS
#endif
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#else
#ifndef _POSIX_C_SOURCE
#define _POSIX_C_SOURCE 200809L
#endif
#include <pthread.h>
#include <time.h>
#endif

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

/* Ends the program if something that a test takes for granted is not so. */
#define CHECK(what) \
    ((what) ? (void)0 \
            : (fprintf(stderr, "%s:%d: not so: %s\n", __FILE__, __LINE__, #what), exit(99)))

typedef struct thread_start {
    void (*run)(void *);
    void *with;
} thread_start;

#ifdef _WIN32

typedef SRWLOCK mutex;
typedef HANDLE thread;

static inline void mutex_init(mutex *m) { InitializeSRWLock(m); }
static inline void mutex_lock(mutex *m) { AcquireSRWLockExclusive(m); }
static inline void mutex_unlock(mutex *m) { ReleaseSRWLockExclusive(m); }

static inline DWORD WINAPI thread_main(LPVOID start)
{
    thread_start *s = (thread_start *)start;
    s->run(s->with);
    return 0;
}
static inline thread thread_begin(thread_start *start)
{
    thread t = CreateThread(NULL, 0, thread_main, start, 0, NULL);
    CHECK(t != NULL);
    return t;
}
static inline void thread_join(thread t)
{
    WaitForSingleObject(t, INFINITE);
    CloseHandle(t);
}
static inline void sleep_ms(unsigned ms) { Sleep(ms); }
static inline uint64_t clock_ns(void)
{
    LARGE_INTEGER now, each_second;
    QueryPerformanceCounter(&now);
    QueryPerformanceFrequency(&each_second);
    return (uint64_t)((double)now.QuadPart * 1e9 / (double)each_second.QuadPart);
}

#else

typedef pthread_mutex_t mutex;
typedef pthread_t thread;

static inline void mutex_init(mutex *m) { pthread_mutex_init(m, NULL); }
static inline void mutex_lock(mutex *m) { pthread_mutex_lock(m); }
static inline void mutex_unlock(mutex *m) { pthread_mutex_unlock(m); }

static inline void *thread_main(void *start)
{
    thread_start *s = (thread_start *)start;
    s->run(s->with);
    return NULL;
}
static inline thread thread_begin(thread_start *start)
{
    thread t;
    CHECK(pthread_create(&t, NULL, thread_main, start) == 0);
    return t;
}
static inline void thread_join(thread t) { pthread_join(t, NULL); }
static inline void sleep_ms(unsigned ms)
{
    struct timespec time;
    time.tv_sec = ms / 1000;
    time.tv_nsec = (long)(ms % 1000) * 1000000;
    nanosleep(&time, NULL);
}
static inline uint64_t clock_ns(void)
{
    struct timespec now;
    clock_gettime(CLOCK_MONOTONIC, &now);
    return (uint64_t)now.tv_sec * 1000000000u + (uint64_t)now.tv_nsec;
}

#endif

#endif
