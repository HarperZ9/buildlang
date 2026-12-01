/* SPDX-FileCopyrightText: 2026 Zain Dana Harper
 * SPDX-License-Identifier: MIT
 * bl_bt_anc2_win.c: Native BuildLang Win32 WASAPI + Bluetooth Baseband + IPolicyConfig
 * Native Link-Keeper Runtime for under-desk A2DP Active-Mode & AFH stabilization.
 */
#define COBJMACROS
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <mmdeviceapi.h>
#include <audioclient.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

#pragma comment(lib, "ole32.lib")

static const GUID BL_CLSID_MMDeviceEnum = {0xBCDE0395, 0xE52F, 0x467C, {0x8E,0x3D,0xC4,0x57,0x92,0x91,0x69,0x2E}};
static const GUID BL_IID_IMMDeviceEnum  = {0xA95664D2, 0x9614, 0x4F35, {0xA7,0x46,0xDE,0x8D,0xB6,0x36,0x17,0xE6}};
static const GUID BL_IID_IAudioClient   = {0x1CB9AD4C, 0xDBFA, 0x4C32, {0xB1,0x78,0xC2,0xF5,0x68,0xA7,0x03,0xB2}};
static const GUID BL_IID_IAudioRender   = {0xF294ACFC, 0x3146, 0x4483, {0xA7,0xBF,0xAD,0xDC,0xA7,0xC2,0x60,0xE2}};
static const GUID BL_CLSID_PolicyConfig = {0x870AF99C, 0x171D, 0x4F9E, {0xAF,0x0D,0xE6,0x3D,0xF4,0x0C,0x2B,0xC9}};
static const GUID BL_IID_IPolicyConfig  = {0xF8679F50, 0x850A, 0x41CF, {0x9C,0x72,0x43,0x0F,0x29,0x02,0x90,0xC8}};

static const wchar_t* W_ANC2_A2DP = L"{0.0.0.00000000}.{125ea154-31d8-41d1-bbbf-aa0e5b20132d}";
static const wchar_t* W_ANC2_HFPR = L"{0.0.0.00000000}.{87eea774-720a-4093-ad65-c57053fb3f7b}";
static const wchar_t* W_ANC2_HFPC = L"{0.0.1.00000000}.{e774a417-6157-43b9-b3e6-0d7f6834f936}";

typedef MMRESULT (WINAPI *PFN_timeBeginPeriod)(UINT);
typedef HANDLE   (WINAPI *PFN_AvSetMm)(LPCSTR, LPDWORD);
typedef HANDLE   (WINAPI *PFN_BtFindFirstRadio)(const void*, HANDLE*);
typedef BOOL     (WINAPI *PFN_BtFindRadioClose)(HANDLE);
typedef DWORD    (WINAPI *PFN_BtGetDeviceInfo)(HANDLE, void*);

static IMMDevice* g_dev = NULL;
static IAudioClient* g_ac = NULL;
static IAudioRenderClient* g_rc = NULL;
static HANDLE g_evt = NULL;
static HANDLE g_mmcss = NULL;
static UINT32 g_buf_frames = 0;
static int32_t g_channels = 2;
static int32_t g_rate = 48000;
static uint32_t g_lfsr = 0xACE1u;

int32_t bl_bt_pin_pcores_and_timer(void) {
    HMODULE winmm = LoadLibraryA("winmm.dll");
    HMODULE avrt = LoadLibraryA("avrt.dll");
    if (winmm) {
        PFN_timeBeginPeriod tbp = (PFN_timeBeginPeriod)GetProcAddress(winmm, "timeBeginPeriod");
        if (tbp) tbp(1);
    }
    if (avrt && !g_mmcss) {
        PFN_AvSetMm avs = (PFN_AvSetMm)GetProcAddress(avrt, "AvSetMmThreadCharacteristicsA");
        DWORD idx = 0;
        if (avs) g_mmcss = avs("Pro Audio", &idx);
    }
    SetPriorityClass(GetCurrentProcess(), HIGH_PRIORITY_CLASS);
    SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
    return g_mmcss ? 1 : 0;
}

int32_t bl_bt_enforce_a2dp_firewall(void) {
    void* p_unk = NULL;
    CoInitializeEx(NULL, COINIT_MULTITHREADED);
    HRESULT hr = CoCreateInstance(&BL_CLSID_PolicyConfig, NULL, CLSCTX_ALL, &BL_IID_IPolicyConfig, &p_unk);
    if (FAILED(hr) || !p_unk) return -1;
    void** vtbl = *(void***)p_unk;
    typedef HRESULT (STDMETHODCALLTYPE *PFN_SetDef)(void*, LPCWSTR, int);
    typedef HRESULT (STDMETHODCALLTYPE *PFN_SetVis)(void*, LPCWSTR, int);
    typedef ULONG   (STDMETHODCALLTYPE *PFN_Rel)(void*);
    PFN_SetDef set_def = (PFN_SetDef)vtbl[13];
    PFN_SetVis set_vis = (PFN_SetVis)vtbl[14];
    PFN_Rel rel = (PFN_Rel)vtbl[2];
    set_vis(p_unk, W_ANC2_A2DP, 1);
    set_def(p_unk, W_ANC2_A2DP, 0);
    set_def(p_unk, W_ANC2_A2DP, 1);
    set_def(p_unk, W_ANC2_A2DP, 2);
    set_vis(p_unk, W_ANC2_HFPR, 0);
    set_vis(p_unk, W_ANC2_HFPC, 0);
    rel(p_unk);
    return 1;
}

int32_t bl_bt_probe_crusher_radio(void) {
    HMODULE bt = LoadLibraryA("BluetoothApis.dll");
    if (!bt) return -1;
    PFN_BtFindFirstRadio f_first = (PFN_BtFindFirstRadio)GetProcAddress(bt, "BluetoothFindFirstRadio");
    PFN_BtFindRadioClose f_close = (PFN_BtFindRadioClose)GetProcAddress(bt, "BluetoothFindRadioClose");
    PFN_BtGetDeviceInfo  f_info  = (PFN_BtGetDeviceInfo)GetProcAddress(bt, "BluetoothGetDeviceInfo");
    if (!f_first || !f_close || !f_info) return -2;
    uint32_t find_params = sizeof(uint32_t);
    HANDLE h_radio = NULL;
    HANDLE h_find = f_first(&find_params, &h_radio);
    if (!h_find || !h_radio) return 0;
    /* BLUETOOTH_DEVICE_INFO_STRUCT is 560 bytes on x64; BTH_ADDR at offset 8 */
    uint8_t dev_info[560];
    memset(dev_info, 0, sizeof(dev_info));
    *(uint32_t*)dev_info = 560;
    *(uint64_t*)(dev_info + 8) = 0x00008C0DD919BB20ULL;
    DWORD rc = f_info(h_radio, dev_info);
    int32_t connected = (rc == 0 && *(int32_t*)(dev_info + 24) != 0) ? 1 : 0;
    CloseHandle(h_radio);
    f_close(h_find);
    return connected;
}

void bl_bt_close_carrier(void) {
    if (g_ac) { IAudioClient_Stop(g_ac); }
    if (g_rc) { IAudioRenderClient_Release(g_rc); g_rc = NULL; }
    if (g_ac) { IAudioClient_Release(g_ac); g_ac = NULL; }
    if (g_dev) { IMMDevice_Release(g_dev); g_dev = NULL; }
    if (g_evt) { CloseHandle(g_evt); g_evt = NULL; }
}

int32_t bl_bt_open_carrier_250ms(void) {
    IMMDeviceEnumerator* en = NULL;
    WAVEFORMATEX* wf = NULL;
    bl_bt_close_carrier();
    CoInitializeEx(NULL, COINIT_MULTITHREADED);
    if (FAILED(CoCreateInstance(&BL_CLSID_MMDeviceEnum, NULL, CLSCTX_ALL, &BL_IID_IMMDeviceEnum, (void**)&en))) return -1;
    HRESULT hr = IMMDeviceEnumerator_GetDevice(en, W_ANC2_A2DP, &g_dev);
    if (FAILED(hr) || !g_dev) {
        hr = IMMDeviceEnumerator_GetDefaultAudioEndpoint(en, eRender, eMultimedia, &g_dev);
    }
    IMMDeviceEnumerator_Release(en);
    if (FAILED(hr) || !g_dev) return -2;
    DWORD state = 0;
    IMMDevice_GetState(g_dev, &state);
    if (state != DEVICE_STATE_ACTIVE) { bl_bt_close_carrier(); return -3; }
    if (FAILED(IMMDevice_Activate(g_dev, &BL_IID_IAudioClient, CLSCTX_ALL, NULL, (void**)&g_ac))) { bl_bt_close_carrier(); return -4; }
    if (FAILED(IAudioClient_GetMixFormat(g_ac, &wf)) || !wf) { bl_bt_close_carrier(); return -5; }
    g_rate = (int32_t)wf->nSamplesPerSec;
    g_channels = (int32_t)wf->nChannels;
    /* Request 250 ms (2,500,000 x 100ns) shared buffer to absorb under-desk L2CAP ARQ retransmissions */
    REFERENCE_TIME dur_250ms = 2500000;
    hr = IAudioClient_Initialize(g_ac, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, dur_250ms, 0, wf, NULL);
    CoTaskMemFree(wf);
    if (FAILED(hr)) { bl_bt_close_carrier(); return -6; }
    g_evt = CreateEventA(NULL, FALSE, FALSE, NULL);
    IAudioClient_SetEventHandle(g_ac, g_evt);
    IAudioClient_GetBufferSize(g_ac, &g_buf_frames);
    if (FAILED(IAudioClient_GetService(g_ac, &BL_IID_IAudioRender, (void**)&g_rc))) { bl_bt_close_carrier(); return -7; }
    if (FAILED(IAudioClient_Start(g_ac))) { bl_bt_close_carrier(); return -8; }
    return (int32_t)((1000ULL * g_buf_frames) / (uint32_t)(g_rate > 0 ? g_rate : 48000));
}

int32_t bl_bt_pump_dither_step(int32_t wait_ms) {
    if (!g_ac || !g_rc || !g_evt) return -1;
    DWORD w = WaitForSingleObject(g_evt, (DWORD)wait_ms);
    if (w != WAIT_OBJECT_0 && w != WAIT_TIMEOUT) return -2;
    UINT32 pad = 0;
    if (FAILED(IAudioClient_GetCurrentPadding(g_ac, &pad))) return -3;
    UINT32 avail = g_buf_frames > pad ? (g_buf_frames - pad) : 0;
    if (avail == 0) return 0;
    BYTE* data = NULL;
    if (FAILED(IAudioRenderClient_GetBuffer(g_rc, avail, &data)) || !data) return -4;
    float* fbuf = (float*)data;
    UINT32 total = avail * (UINT32)g_channels;
    /* -96 dBFS TPDF sub-audible dither: prevents Bluetooth Sniff-Mode & headphone DSP sleep with zero audible noise */
    for (UINT32 i = 0; i < total; ++i) {
        g_lfsr = (g_lfsr >> 1) ^ (-(int32_t)(g_lfsr & 1u) & 0xB400u);
        float d = ((int32_t)(g_lfsr & 3u) - 1) * 1.0e-5f;
        fbuf[i] = d;
    }
    if (FAILED(IAudioRenderClient_ReleaseBuffer(g_rc, avail, 0))) return -5;
    return (int32_t)avail;
}

void bl_bt_sleep_ms(int32_t ms) {
    Sleep((DWORD)(ms > 0 ? ms : 1));
}
