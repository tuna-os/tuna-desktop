/* The system calls Blood's library does not offer: a Unix server socket that carries file
 * descriptors, shared memory from a client, and the pixel copy Smithay leaves to pixman. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define MAX_FDS 28 /* libwayland's limit per message */

/* Listens on $XDG_RUNTIME_DIR/<name>. Returns the descriptor, or -1. */
int tbw_listen(const uint8_t *name, size_t len) {
    const char *dir = getenv("XDG_RUNTIME_DIR");
    struct sockaddr_un addr = {.sun_family = AF_UNIX};
    if (!dir || snprintf(addr.sun_path, sizeof addr.sun_path, "%s/%.*s", dir, (int)len,
                         (const char *)name) >= (int)sizeof addr.sun_path)
        return -1;
    int fd = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
    if (fd < 0) return -1;
    /* A socket left by a server that died is removed; one that answers is kept. */
    if (connect(fd, (struct sockaddr *)&addr, sizeof addr) == 0) { close(fd); return -1; }
    unlink(addr.sun_path);
    if (bind(fd, (struct sockaddr *)&addr, sizeof addr) != 0 || listen(fd, 16) != 0) {
        close(fd);
        return -1;
    }
    return fd;
}

int tbw_accept(int fd) { return accept4(fd, NULL, NULL, SOCK_CLOEXEC); }

/* Waits for input. `ready[i]` is set to 1 when `fds[i]` can be read or has hung up. */
int tbw_poll(const int32_t *fds, size_t n, uint8_t *ready, size_t nready, int timeout_ms) {
    struct pollfd p[64];
    if (n > 64) n = 64;
    for (size_t i = 0; i < n; i++) p[i] = (struct pollfd){.fd = fds[i], .events = POLLIN};
    int r = poll(p, n, timeout_ms);
    for (size_t i = 0; i < n && i < nready; i++)
        ready[i] = r > 0 && (p[i].revents & (POLLIN | POLLHUP | POLLERR)) ? 1 : 0;
    return r;
}

/* Reads bytes and any descriptors sent with them. Returns the byte count, 0 at end, -1 on error. */
int64_t tbw_recv(int fd, uint8_t *buf, size_t cap, int32_t *fds, size_t nfds, uint32_t *got) {
    union { struct cmsghdr h; char space[CMSG_SPACE(sizeof(int) * MAX_FDS)]; } ctl;
    struct iovec io = {.iov_base = buf, .iov_len = cap};
    struct msghdr m = {.msg_iov = &io, .msg_iovlen = 1, .msg_control = ctl.space,
                       .msg_controllen = sizeof ctl.space};
    *got = 0;
    ssize_t n;
    do n = recvmsg(fd, &m, MSG_CMSG_CLOEXEC); while (n < 0 && errno == EINTR);
    if (n < 0) return -1;
    for (struct cmsghdr *c = CMSG_FIRSTHDR(&m); c; c = CMSG_NXTHDR(&m, c)) {
        if (c->cmsg_level != SOL_SOCKET || c->cmsg_type != SCM_RIGHTS) continue;
        size_t count = (c->cmsg_len - CMSG_LEN(0)) / sizeof(int);
        for (size_t i = 0; i < count; i++) {
            int received;
            memcpy(&received, CMSG_DATA(c) + i * sizeof(int), sizeof(int));
            if (*got < nfds) fds[(*got)++] = received; else close(received);
        }
    }
    return n;
}

/* Writes all of `buf`. A client that stops reading is dropped rather than waited for. */
int tbw_send(int fd, const uint8_t *buf, size_t len) {
    size_t at = 0;
    while (at < len) {
        ssize_t n = send(fd, buf + at, len - at, MSG_NOSIGNAL | MSG_DONTWAIT);
        if (n < 0 && errno == EINTR) continue;
        if (n <= 0) return -1;
        at += (size_t)n;
    }
    return 0;
}

void tbw_close(int fd) { close(fd); }

/* A client's shared memory pool. The size comes from the client, so it is checked against the
 * file: reading past the end of a mapped file would kill the server. */
struct pool { int fd; uint8_t *data; size_t size; };

static int pool_remap(struct pool *p, size_t size) {
    struct stat st;
    if (size == 0 || fstat(p->fd, &st) != 0 || (size_t)st.st_size < size) return -1;
    void *data = mmap(NULL, size, PROT_READ, MAP_SHARED, p->fd, 0);
    if (data == MAP_FAILED) return -1;
    if (p->data) munmap(p->data, p->size);
    p->data = data;
    p->size = size;
    return 0;
}

/* Takes ownership of `fd`. Returns 0 on failure. */
uint64_t tbw_pool_map(int fd, int32_t size) {
    struct pool *p = calloc(1, sizeof *p);
    if (!p) { close(fd); return 0; }
    p->fd = fd;
    if (size <= 0 || pool_remap(p, (size_t)size) != 0) { close(fd); free(p); return 0; }
    return (uint64_t)(uintptr_t)p;
}

int tbw_pool_resize(uint64_t h, int32_t size) {
    struct pool *p = (struct pool *)(uintptr_t)h;
    return p && size > 0 ? pool_remap(p, (size_t)size) : -1;
}

void tbw_pool_free(uint64_t h) {
    struct pool *p = (struct pool *)(uintptr_t)h;
    if (!p) return;
    if (p->data) munmap(p->data, p->size);
    close(p->fd);
    free(p);
}

/* A picture in memory: a window's last committed contents, or the whole output. */
struct image { int32_t w, h; uint32_t *px; };

static struct image *image_of(uint64_t h) { return (struct image *)(uintptr_t)h; }

uint64_t tbw_image_new(int32_t w, int32_t h) {
    if (w <= 0 || h <= 0 || w > 16384 || h > 16384) return 0;
    struct image *i = calloc(1, sizeof *i);
    if (!i) return 0;
    i->w = w;
    i->h = h;
    i->px = calloc((size_t)w * (size_t)h, 4);
    if (!i->px) { free(i); return 0; }
    return (uint64_t)(uintptr_t)i;
}

void tbw_image_free(uint64_t h) {
    if (!h) return;
    free(image_of(h)->px);
    free(image_of(h));
}

/* Copies a buffer out of a pool, so that it can be released to the client at once.
 * Returns 0 when the buffer does not fit in the pool. */
uint64_t tbw_image_from_pool(uint64_t pool, int32_t offset, int32_t w, int32_t h, int32_t stride,
                             uint32_t opaque) {
    struct pool *p = (struct pool *)(uintptr_t)pool;
    if (!p || offset < 0 || w <= 0 || h <= 0 || stride < (int64_t)w * 4 ||
        (uint64_t)offset + (uint64_t)stride * (uint64_t)h > p->size)
        return 0;
    uint64_t out = tbw_image_new(w, h);
    if (!out) return 0;
    struct image *i = image_of(out);
    for (int32_t y = 0; y < h; y++) {
        memcpy(i->px + (size_t)y * w, p->data + offset + (size_t)y * stride, (size_t)w * 4);
        if (opaque)
            for (int32_t x = 0; x < w; x++) i->px[(size_t)y * w + x] |= 0xff000000u;
    }
    return out;
}

void tbw_fill(uint64_t dst, int32_t x, int32_t y, int32_t w, int32_t h, uint32_t argb) {
    struct image *d = image_of(dst);
    if (!d) return;
    for (int64_t row = y < 0 ? 0 : y; row < (int64_t)y + h && row < d->h; row++)
        for (int64_t col = x < 0 ? 0 : x; col < (int64_t)x + w && col < d->w; col++)
            d->px[row * d->w + col] = argb;
}

/* Draws `src` over `dst` with its top left at (x, y). Wayland's ARGB is premultiplied. */
void tbw_blend(uint64_t dst, uint64_t src, int32_t x, int32_t y) {
    struct image *d = image_of(dst), *s = image_of(src);
    if (!d || !s) return;
    for (int64_t row = 0; row < s->h; row++) {
        int64_t ty = y + row;
        if (ty < 0 || ty >= d->h) continue;
        for (int64_t col = 0; col < s->w; col++) {
            int64_t tx = x + col;
            if (tx < 0 || tx >= d->w) continue;
            uint32_t a = s->px[row * s->w + col];
            uint32_t *under = &d->px[ty * d->w + tx];
            uint32_t keep = 255 - (a >> 24), out = 0;
            for (int shift = 0; shift < 32; shift += 8) {
                uint32_t c = ((a >> shift) & 255) + (((*under >> shift) & 255) * keep + 127) / 255;
                out |= (c > 255 ? 255 : c) << shift;
            }
            *under = out;
        }
    }
}

/* Writes a PPM, which needs no image library. */
int tbw_write_ppm(uint64_t h, const uint8_t *path, size_t len) {
    struct image *i = image_of(h);
    char name[4096];
    if (!i || len >= sizeof name) return -1;
    memcpy(name, path, len);
    name[len] = 0;
    FILE *f = fopen(name, "wb");
    if (!f) return -1;
    fprintf(f, "P6\n%d %d\n255\n", i->w, i->h);
    for (size_t p = 0; p < (size_t)i->w * i->h; p++) {
        uint8_t rgb[3] = {(i->px[p] >> 16) & 255, (i->px[p] >> 8) & 255, i->px[p] & 255};
        fwrite(rgb, 1, 3, f);
    }
    return fclose(f);
}

/* Runs `cmd` with a shell, pointed at this server. */
void tbw_spawn(const uint8_t *cmd, size_t len, const uint8_t *display, size_t dlen) {
    char *line = strndup((const char *)cmd, len), *name = strndup((const char *)display, dlen);
    if (line && name && *line && fork() == 0) {
        setenv("WAYLAND_DISPLAY", name, 1);
        const char *dir = getenv("XDG_RUNTIME_DIR");
        char control[4096];
        if (dir && snprintf(control, sizeof control, "%s/tuna-blood.sock", dir) < (int)sizeof control)
            setenv("TUNA_BLOOD_SOCK", control, 1);
        unsetenv("DISPLAY");
        execl("/bin/sh", "sh", "-c", line, (char *)NULL);
        _exit(127);
    }
    free(line);
    free(name);
}

uint64_t tbw_millis(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (uint64_t)t.tv_sec * 1000 + (uint64_t)t.tv_nsec / 1000000;
}

/* For tests: shared memory filled with one colour, as a client would make it. */
int tbw_test_memfd(uint32_t argb, int32_t size) {
    int fd = memfd_create("tbw-test", MFD_CLOEXEC);
    if (fd < 0 || size <= 0 || ftruncate(fd, size) != 0) return -1;
    for (int32_t at = 0; at + 4 <= size; at += 4)
        if (pwrite(fd, &argb, 4, at) != 4) return -1;
    return fd;
}

uint32_t tbw_pixel(uint64_t h, int32_t x, int32_t y) {
    struct image *i = image_of(h);
    return i && x >= 0 && y >= 0 && x < i->w && y < i->h ? i->px[(size_t)y * i->w + x] : 0;
}
