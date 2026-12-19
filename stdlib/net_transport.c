/* SPDX-FileCopyrightText: 2026 Zain Dana Harper
 * SPDX-License-Identifier: MIT
 * Cross-platform zero-dependency non-blocking UDP datagram & TCP_NODELAY RPC transport for BuildLang stdlib/net.bld.
 */
#ifndef BL_STDLIB_NET_TRANSPORT_C
#define BL_STDLIB_NET_TRANSPORT_C

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#include <winsock2.h>
#include <ws2tcpip.h>
#ifdef _MSC_VER
#pragma comment(lib, "ws2_32.lib")
#endif
typedef SOCKET bl_net_fd_t;
#define BL_NET_BAD_FD INVALID_SOCKET
static int bl_net_wsa_once = 0;
static void bl_net_init_once(void) {
    if (!bl_net_wsa_once) {
        WSADATA wsa;
        if (WSAStartup(MAKEWORD(2, 2), &wsa) == 0) bl_net_wsa_once = 1;
    }
}
static int bl_net_set_nonblock(bl_net_fd_t fd) {
    u_long mode = 1;
    return ioctlsocket(fd, FIONBIO, &mode) == 0 ? 0 : -1;
}
static void bl_net_close_fd(bl_net_fd_t fd) { closesocket(fd); }
#else
#include <arpa/inet.h>
#include <fcntl.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <sys/socket.h>
#include <unistd.h>
typedef int bl_net_fd_t;
#define BL_NET_BAD_FD (-1)
static void bl_net_init_once(void) {}
static int bl_net_set_nonblock(bl_net_fd_t fd) {
    int flags = fcntl(fd, F_GETFL, 0);
    if (flags < 0) return -1;
    return fcntl(fd, F_SETFL, flags | O_NONBLOCK) == 0 ? 0 : -1;
}
static void bl_net_close_fd(bl_net_fd_t fd) { close(fd); }
#endif

int64_t bl_udp_bind_loopback(int64_t port, int64_t nonblocking) {
    struct sockaddr_in addr;
    int opt = 1;
    bl_net_fd_t fd;
    bl_net_init_once();
    fd = socket(AF_INET, SOCK_DGRAM, IPPROTO_UDP);
    if (fd == BL_NET_BAD_FD) return -1;
    setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, (const char *)&opt, sizeof(opt));
    if (nonblocking != 0 && bl_net_set_nonblock(fd) != 0) {
        bl_net_close_fd(fd);
        return -2;
    }
    memset(&addr, 0, sizeof(addr));
    addr.sin_family = AF_INET;
    addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    addr.sin_port = htons((uint16_t)(port & 65535));
    if (bind(fd, (struct sockaddr *)&addr, sizeof(addr)) != 0) {
        bl_net_close_fd(fd);
        return -3;
    }
    return (int64_t)fd;
}

int64_t bl_udp_local_port(int64_t fd_i64) {
    struct sockaddr_in addr;
    socklen_t len = (socklen_t)sizeof(addr);
    if (fd_i64 < 0) return -1;
    memset(&addr, 0, sizeof(addr));
    if (getsockname((bl_net_fd_t)fd_i64, (struct sockaddr *)&addr, &len) != 0) return -1;
    return (int64_t)ntohs(addr.sin_port);
}

int64_t bl_udp_send_loopback(int64_t fd_i64, int64_t dst_port, const uint8_t *buf, int64_t len) {
    struct sockaddr_in dst;
    if (fd_i64 < 0 || !buf || len < 0) return -1;
    memset(&dst, 0, sizeof(dst));
    dst.sin_family = AF_INET;
    dst.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    dst.sin_port = htons((uint16_t)(dst_port & 65535));
    return (int64_t)sendto((bl_net_fd_t)fd_i64, (const char *)buf, (size_t)len, 0, (struct sockaddr *)&dst, sizeof(dst));
}

int64_t bl_udp_recv_loopback(int64_t fd_i64, uint8_t *out_buf, int64_t cap) {
    struct sockaddr_in src;
    socklen_t slen = (socklen_t)sizeof(src);
    if (fd_i64 < 0 || !out_buf || cap <= 0) return -1;
    return (int64_t)recvfrom((bl_net_fd_t)fd_i64, (char *)out_buf, (size_t)cap, 0, (struct sockaddr *)&src, &slen);
}

int64_t bl_tcp_connect_nodelay_loopback(int64_t dst_port) {
    struct sockaddr_in dst;
    int one = 1;
    bl_net_fd_t fd;
    bl_net_init_once();
    fd = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    if (fd == BL_NET_BAD_FD) return -1;
    setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, (const char *)&one, sizeof(one));
    memset(&dst, 0, sizeof(dst));
    dst.sin_family = AF_INET;
    dst.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    dst.sin_port = htons((uint16_t)(dst_port & 65535));
    if (connect(fd, (struct sockaddr *)&dst, sizeof(dst)) != 0) {
        bl_net_close_fd(fd);
        return -2;
    }
    return (int64_t)fd;
}

void bl_net_close(int64_t fd_i64) {
    if (fd_i64 >= 0) bl_net_close_fd((bl_net_fd_t)fd_i64);
}

#endif /* BL_STDLIB_NET_TRANSPORT_C */
