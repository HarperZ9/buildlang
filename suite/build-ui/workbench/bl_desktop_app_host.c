/* SPDX-FileCopyrightText: 2026 Zain Dana Harper
 * SPDX-License-Identifier: MIT
 * Cross-platform native C11 loopback HTTP & desktop window host for BuildLang apps.
 * Zero Node.js, zero Python, zero external dependencies (Winsock2/Shell32 on Win32, POSIX sockets on Linux/macOS).
 */
#ifndef BL_DESKTOP_APP_HOST_C_INCLUDED
#define BL_DESKTOP_APP_HOST_C_INCLUDED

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
#include <shellapi.h>
#ifdef _MSC_VER
#pragma comment(lib, "ws2_32.lib")
#pragma comment(lib, "shell32.lib")
#endif
typedef SOCKET bl_sock_t;
#define BL_INVALID_SOCK INVALID_SOCKET
static void bl_close_sock(bl_sock_t s) { closesocket(s); }
#else
#include <arpa/inet.h>
#include <netinet/in.h>
#include <sys/socket.h>
#include <unistd.h>
typedef int bl_sock_t;
#define BL_INVALID_SOCK (-1)
static void bl_close_sock(bl_sock_t s) { close(s); }
#endif

static int bl_file_exists(const char *path) {
    FILE *fp;
    if (!path || !path[0]) return 0;
    fp = fopen(path, "rb");
    if (!fp) return 0;
    fclose(fp);
    return 1;
}

static void bl_resolve_root(const char *hint_root, const char *default_file, char *out_root, size_t out_cap) {
    char probe[2048];
    const char *candidates[4];
    int n = 0, i;
    if (hint_root && hint_root[0]) candidates[n++] = hint_root;
    candidates[n++] = ".";

    for (i = 0; i < n; ++i) {
        snprintf(probe, sizeof(probe), "%s/%s", candidates[i], default_file);
        if (bl_file_exists(probe)) {
            snprintf(out_root, out_cap, "%s", candidates[i]);
            return;
        }
    }

#ifdef _WIN32
    {
        char exe_path[1024];
        DWORD len = GetModuleFileNameA(NULL, exe_path, (DWORD)sizeof(exe_path));
        if (len > 0 && len < sizeof(exe_path)) {
            char *slash = strrchr(exe_path, '\\');
            if (!slash) slash = strrchr(exe_path, '/');
            if (slash) {
                *slash = '\0';
                snprintf(probe, sizeof(probe), "%s/%s", exe_path, default_file);
                if (bl_file_exists(probe)) {
                    snprintf(out_root, out_cap, "%s", exe_path);
                    return;
                }
                if (hint_root && hint_root[0]) {
                    snprintf(probe, sizeof(probe), "%s/%s/%s", exe_path, hint_root, default_file);
                    if (bl_file_exists(probe)) {
                        snprintf(out_root, out_cap, "%s/%s", exe_path, hint_root);
                        return;
                    }
                }
            }
        }
    }
#endif
    snprintf(out_root, out_cap, "%s", (hint_root && hint_root[0]) ? hint_root : ".");
}

static const char *bl_mime_type(const char *path) {
    const char *dot = strrchr(path, '.');
    if (!dot) return "application/octet-stream";
    if (strcmp(dot, ".html") == 0 || strcmp(dot, ".htm") == 0) return "text/html; charset=utf-8";
    if (strcmp(dot, ".wasm") == 0) return "application/wasm";
    if (strcmp(dot, ".js") == 0 || strcmp(dot, ".mjs") == 0) return "text/javascript; charset=utf-8";
    if (strcmp(dot, ".css") == 0) return "text/css; charset=utf-8";
    if (strcmp(dot, ".json") == 0) return "application/json; charset=utf-8";
    if (strcmp(dot, ".svg") == 0) return "image/svg+xml";
    if (strcmp(dot, ".png") == 0) return "image/png";
    if (strcmp(dot, ".ico") == 0) return "image/x-icon";
    if (strcmp(dot, ".txt") == 0 || strcmp(dot, ".bld") == 0 || strcmp(dot, ".md") == 0) return "text/plain; charset=utf-8";
    return "application/octet-stream";
}

static int bl_send_all(bl_sock_t client, const char *buf, size_t len) {
    size_t sent = 0;
    while (sent < len) {
        int chunk = (int)((len - sent) > 65536 ? 65536 : (len - sent));
        int rc = (int)send(client, buf + sent, (size_t)chunk, 0);
        if (rc <= 0) return -1;
        sent += (size_t)rc;
    }
    return 0;
}

static void bl_open_app_window(const char *url) {
#ifdef _WIN32
    char params[512];
    HINSTANCE h;
    snprintf(params, sizeof(params), "--app=%s", url);
    h = ShellExecuteA(NULL, "open", "msedge.exe", params, NULL, SW_SHOWNORMAL);
    if ((intptr_t)h <= 32) {
        ShellExecuteA(NULL, "open", url, NULL, NULL, SW_SHOWNORMAL);
    }
#elif defined(__APPLE__)
    char cmd[512];
    snprintf(cmd, sizeof(cmd), "open '%s' >/dev/null 2>&1 &", url);
    if (system(cmd) != 0) {}
#else
    char cmd[512];
    snprintf(cmd, sizeof(cmd), "xdg-open '%s' >/dev/null 2>&1 &", url);
    if (system(cmd) != 0) {}
#endif
}

static void bl_handle_http_client(bl_sock_t client, const char *root_dir, const char *default_file) {
    char req[4096];
    char method[16], raw_uri[1024], clean_uri[1024], fs_path[2048], hdr[512];
    int n = (int)recv(client, req, sizeof(req) - 1, 0);
    char *q;
    FILE *fp;
    long sz;
    char *body;

    if (n <= 0) return;
    req[n] = '\0';
    method[0] = '\0';
    raw_uri[0] = '\0';
    if (sscanf(req, "%15s %1023s", method, raw_uri) != 2) return;

    if (strcmp(method, "GET") != 0 && strcmp(method, "HEAD") != 0) {
        const char *resp = "HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        bl_send_all(client, resp, strlen(resp));
        return;
    }

    q = strchr(raw_uri, '?');
    if (q) *q = '\0';
    q = strchr(raw_uri, '#');
    if (q) *q = '\0';

    if (strstr(raw_uri, "..") != NULL || raw_uri[0] != '/') {
        const char *resp = "HTTP/1.1 403 Forbidden\r\nContent-Length: 9\r\nConnection: close\r\n\r\nForbidden";
        bl_send_all(client, resp, strlen(resp));
        return;
    }

    if (strcmp(raw_uri, "/") == 0) {
        snprintf(clean_uri, sizeof(clean_uri), "%s", default_file);
    } else {
        snprintf(clean_uri, sizeof(clean_uri), "%s", raw_uri + 1);
    }

    snprintf(fs_path, sizeof(fs_path), "%s/%s", root_dir, clean_uri);
    fp = fopen(fs_path, "rb");
    if (!fp) {
        const char *resp = "HTTP/1.1 404 Not Found\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: 9\r\nConnection: close\r\n\r\nNot Found";
        bl_send_all(client, resp, strlen(resp));
        return;
    }

    if (fseek(fp, 0, SEEK_END) != 0 || (sz = ftell(fp)) < 0 || fseek(fp, 0, SEEK_SET) != 0) {
        fclose(fp);
        return;
    }

    snprintf(
        hdr, sizeof(hdr),
        "HTTP/1.1 200 OK\r\n"
        "Content-Type: %s\r\n"
        "Content-Length: %ld\r\n"
        "Cache-Control: no-store\r\n"
        "Cross-Origin-Opener-Policy: same-origin\r\n"
        "Connection: close\r\n\r\n",
        bl_mime_type(fs_path), sz
    );
    bl_send_all(client, hdr, strlen(hdr));

    if (strcmp(method, "GET") == 0 && sz > 0) {
        body = (char *)malloc((size_t)sz);
        if (body) {
            size_t rd = fread(body, 1, (size_t)sz, fp);
            if (rd > 0) bl_send_all(client, body, rd);
            free(body);
        }
    }
    fclose(fp);
}

int64_t bl_run_desktop_app(const char *root_dir, const char *default_file, int64_t port, int64_t auto_open) {
    char resolved_root[1024];
    char entry_check[2048];
    char url[256];
    struct sockaddr_in addr;
    bl_sock_t srv;
    int opt = 1;
    const char *def_f = (default_file && default_file[0]) ? default_file : "index.html";
    uint16_t bind_port = (port > 0 && port <= 65535) ? (uint16_t)port : 8746;

#ifdef _WIN32
    WSADATA wsa;
    if (WSAStartup(MAKEWORD(2, 2), &wsa) != 0) return 1;
#endif

    bl_resolve_root(root_dir, def_f, resolved_root, sizeof(resolved_root));
    snprintf(entry_check, sizeof(entry_check), "%s/%s", resolved_root, def_f);
    if (!bl_file_exists(entry_check)) {
        fprintf(stderr, "[bl_desktop_app_host] Entry file not found: %s\n", entry_check);
        return 5;
    }

    srv = socket(AF_INET, SOCK_STREAM, 0);
    if (srv == BL_INVALID_SOCK) return 2;

    setsockopt(srv, SOL_SOCKET, SO_REUSEADDR, (const char *)&opt, sizeof(opt));
    memset(&addr, 0, sizeof(addr));
    addr.sin_family = AF_INET;
    addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    addr.sin_port = htons(bind_port);

    if (bind(srv, (struct sockaddr *)&addr, sizeof(addr)) != 0) {
        bl_close_sock(srv);
        return 3;
    }
    if (listen(srv, 32) != 0) {
        bl_close_sock(srv);
        return 4;
    }

    snprintf(url, sizeof(url), "http://127.0.0.1:%u/%s", (unsigned)bind_port, def_f);
    printf("[bl_desktop_app_host] Serving root='%s' at %s\n", resolved_root, url);
    fflush(stdout);

    if (auto_open == -1) {
        bl_close_sock(srv);
        return 0;
    }
    if (auto_open > 0) {
        bl_open_app_window(url);
    }

    for (;;) {
        struct sockaddr_in cli_addr;
        socklen_t cli_len = (socklen_t)sizeof(cli_addr);
        bl_sock_t client = accept(srv, (struct sockaddr *)&cli_addr, &cli_len);
        if (client == BL_INVALID_SOCK) continue;
        bl_handle_http_client(client, resolved_root, def_f);
        bl_close_sock(client);
    }
}

#endif /* BL_DESKTOP_APP_HOST_C_INCLUDED */
