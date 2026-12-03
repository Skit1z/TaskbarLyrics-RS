// Native NSIS buttons: keep keyboard, focus and click semantics; paint a rounded surface.
#define _WIN32_WINNT 0x0601
#include <windows.h>
#include <commctrl.h>
#include <stdlib.h>
#include <tlhelp32.h>
#include <math.h>

typedef struct stack_t { struct stack_t *next; WCHAR text[1]; } stack_t;
typedef struct { COLORREF background, accent, foreground; int radius; BOOL hover, link; } Style;
static int pop_int(stack_t **stack) {
    if (!*stack) return 0;
    stack_t *entry = *stack; int value = (int)wcstoul(entry->text, NULL, 0);
    *stack = entry->next; GlobalFree(entry); return value;
}
static LRESULT CALLBACK button_proc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp, UINT_PTR id, DWORD_PTR data) {
    Style *style = (Style *)data;
    if (msg == WM_NCDESTROY) {
        RemoveWindowSubclass(hwnd, button_proc, id); HeapFree(GetProcessHeap(), 0, style);
        return DefSubclassProc(hwnd, msg, wp, lp);
    }
    if (msg == WM_ERASEBKGND) return 1;
    if (msg == WM_MOUSEMOVE && !style->hover) {
        TRACKMOUSEEVENT tracking = { sizeof(tracking), TME_LEAVE, hwnd, 0 };
        style->hover = TRUE; TrackMouseEvent(&tracking); InvalidateRect(hwnd, NULL, FALSE);
    }
    if (msg == WM_MOUSELEAVE) { style->hover = FALSE; InvalidateRect(hwnd, NULL, FALSE); }
    if (msg == WM_PAINT || msg == WM_PRINTCLIENT) {
        PAINTSTRUCT paint; HDC dc = msg == WM_PAINT ? BeginPaint(hwnd, &paint) : (HDC)wp;
        RECT rect; GetClientRect(hwnd, &rect);
        int width = rect.right, height = rect.bottom;
        if (width > 0 && height > 0) {
            // Supersampling provides smooth corners without a window region or an external graphics runtime.
            HDC memory = CreateCompatibleDC(dc); HBITMAP bitmap = CreateCompatibleBitmap(dc, width * 4, height * 4);
            HGDIOBJ previous = SelectObject(memory, bitmap);
            RECT large = {0, 0, width * 4, height * 4};
            HBRUSH background = CreateSolidBrush(style->background); FillRect(memory, &large, background); DeleteObject(background);
            COLORREF color = style->accent; LRESULT state = SendMessage(hwnd, BM_GETSTATE, 0, 0);
            if (!IsWindowEnabled(hwnd)) color = RGB(128,128,128);
            else if (state & BST_PUSHED) color = style->accent == RGB(0,103,192) ? RGB(0,80,148) : RGB(58,165,219);
            else if (style->hover) color = style->accent == RGB(0,103,192) ? RGB(0,91,170) : RGB(103,204,255);
            if (style->link) color = style->background;
            HBRUSH fill = CreateSolidBrush(color); HGDIOBJ oldbrush = SelectObject(memory, fill);
            HGDIOBJ oldpen = SelectObject(memory, GetStockObject(NULL_PEN));
            RoundRect(memory, 0, 0, width * 4 + 1, height * 4 + 1, style->radius * 8, style->radius * 8);
            SetStretchBltMode(dc, HALFTONE); SetBrushOrgEx(dc, 0, 0, NULL);
            StretchBlt(dc, 0, 0, width, height, memory, 0, 0, width*4, height*4, SRCCOPY);
            SelectObject(memory, oldpen); SelectObject(memory, oldbrush); DeleteObject(fill);
            SelectObject(memory, previous); DeleteObject(bitmap); DeleteDC(memory);
            WCHAR text[128]; GetWindowTextW(hwnd, text, 128);
            HFONT font = (HFONT)SendMessage(hwnd, WM_GETFONT, 0, 0); HGDIOBJ oldfont = SelectObject(dc, font);
            SetBkMode(dc, TRANSPARENT); SetTextColor(dc, style->foreground);
            DrawTextW(dc, text, -1, &rect, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            SelectObject(dc, oldfont);
            if (GetFocus() == hwnd && !(SendMessage(hwnd, WM_QUERYUISTATE, 0, 0) & UISF_HIDEFOCUS)) {
                RECT focus = rect; InflateRect(&focus, -4, -4); DrawFocusRect(dc, &focus);
            }
        }
        if (msg == WM_PAINT) EndPaint(hwnd, &paint);
        return 0;
    }
    LRESULT result = DefSubclassProc(hwnd, msg, wp, lp);
    if (msg == WM_SETFOCUS || msg == WM_KILLFOCUS || msg == BM_SETSTATE || msg == WM_ENABLE || msg == WM_UPDATEUISTATE)
        InvalidateRect(hwnd, NULL, FALSE);
    return result;
}

static void pop_text(stack_t **stack, WCHAR *text, int capacity) {
    text[0] = 0;
    if (*stack) {
        stack_t *entry = *stack;
        lstrcpynW(text, entry->text, capacity);
        *stack = entry->next; GlobalFree(entry);
    }
}
static void push_int(stack_t **stack, int capacity, INT_PTR value) {
    stack_t *entry = GlobalAlloc(GPTR, sizeof(stack_t) + capacity * sizeof(WCHAR));
    if (!entry) return;
    wsprintfW(entry->text, L"%Id", value); entry->next = *stack; *stack = entry;
}

__declspec(dllexport) void __cdecl Font(HWND parent, int capacity, WCHAR *variables, stack_t **stack, void *extra) {
    int dpi = pop_int(stack), height = pop_int(stack), weight = pop_int(stack);
    HFONT font = CreateFontW(-MulDiv(height, dpi, 96), 0, 0, 0, weight, FALSE, FALSE, FALSE,
        DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY,
        DEFAULT_PITCH, L"Microsoft YaHei UI");
    (void)parent; (void)variables; (void)extra;
    push_int(stack, capacity, (INT_PTR)font);
}
__declspec(dllexport) void __cdecl Link(HWND parent, int capacity, WCHAR *variables, stack_t **stack, void *extra) {
    HWND hwnd = (HWND)(INT_PTR)pop_int(stack);
    Style *style = HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(Style));
    (void)parent; (void)capacity; (void)variables; (void)extra;
    if (!style) return;
    style->accent = style->foreground = (COLORREF)pop_int(stack);
    style->background = (COLORREF)pop_int(stack); style->link = TRUE;
    if (!SetWindowSubclass(hwnd, button_proc, 1, (DWORD_PTR)style)) HeapFree(GetProcessHeap(), 0, style);
    InvalidateRect(hwnd, NULL, TRUE);
}
__declspec(dllexport) void __cdecl CenterCheck(HWND parent, int capacity, WCHAR *variables, stack_t **stack, void *extra) {
    HWND check = (HWND)(INT_PTR)pop_int(stack), label = (HWND)(INT_PTR)pop_int(stack);
    int dpi = pop_int(stack), gap = MulDiv(8, dpi, 96), box = MulDiv(16, dpi, 96);
    HWND page = GetParent(check); RECT area, bounds; SIZE extent = {0}; WCHAR text[512];
    HDC dc = GetDC(label); HGDIOBJ old = SelectObject(dc, (HFONT)SendMessage(label, WM_GETFONT, 0, 0));
    (void)parent; (void)capacity; (void)variables; (void)extra;
    GetWindowTextW(label, text, 512); GetTextExtentPoint32W(dc, text, lstrlenW(text), &extent);
    SelectObject(dc, old); ReleaseDC(label, dc); GetClientRect(page, &area); GetWindowRect(label, &bounds);
    MapWindowPoints(NULL, page, (POINT *)&bounds, 2);
    {
        int x = (area.right - box - gap - extent.cx) / 2;
        SetWindowPos(check, NULL, x, bounds.top, box, bounds.bottom - bounds.top, SWP_NOZORDER | SWP_NOACTIVATE);
        SetWindowPos(label, NULL, x + box + gap, bounds.top, extent.cx + 2, bounds.bottom - bounds.top, SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

typedef struct {
    COLORREF background, foreground, track;
    HICON icon;
    BOOL progress;
    double displayed, target;
} Surface;
static void paint_surface(HWND hwnd, HDC dc, Surface *surface) {
    RECT rect; GetClientRect(hwnd, &rect);
    HDC memory = CreateCompatibleDC(dc); HBITMAP bitmap = CreateCompatibleBitmap(dc, max(1,rect.right), max(1,rect.bottom));
    HGDIOBJ previous = SelectObject(memory, bitmap); HBRUSH brush = CreateSolidBrush(surface->background);
    FillRect(memory, &rect, brush); DeleteObject(brush);
    if (surface->progress) {
        RECT fill = rect; brush = CreateSolidBrush(surface->track); FillRect(memory, &rect, brush); DeleteObject(brush);
        fill.right = (LONG)(rect.right * surface->displayed + 0.5);
        brush = CreateSolidBrush(surface->foreground); FillRect(memory, &fill, brush); DeleteObject(brush);
    } else if (surface->icon) {
        DrawIconEx(memory, 0, 0, surface->icon, rect.right, rect.bottom, 0, NULL, DI_NORMAL);
    } else {
        WCHAR text[1024]; HFONT font = (HFONT)SendMessage(hwnd, WM_GETFONT, 0, 0);
        HGDIOBJ oldfont = SelectObject(memory, font); GetWindowTextW(hwnd, text, 1024);
        SetBkMode(memory, TRANSPARENT); SetTextColor(memory, surface->foreground);
        UINT alignment = (GetWindowLongPtr(hwnd, GWL_STYLE) & 31) == SS_CENTER ? DT_CENTER : DT_LEFT;
        DrawTextW(memory, text, -1, &rect, alignment | DT_VCENTER | DT_SINGLELINE | DT_PATH_ELLIPSIS | DT_NOPREFIX);
        SelectObject(memory, oldfont);
    }
    BitBlt(dc, 0, 0, rect.right, rect.bottom, memory, 0, 0, SRCCOPY);
    SelectObject(memory, previous); DeleteObject(bitmap); DeleteDC(memory);
}
static LRESULT CALLBACK surface_proc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp, UINT_PTR id, DWORD_PTR data) {
    Surface *surface = (Surface *)data;
    if (msg == WM_NCDESTROY) {
        KillTimer(hwnd, 37); RemoveWindowSubclass(hwnd, surface_proc, id);
        if (surface->icon) DestroyIcon(surface->icon);
        HeapFree(GetProcessHeap(), 0, surface);
        return DefSubclassProc(hwnd, msg, wp, lp);
    }
    // The native STATIC control paints synchronously on text changes.
    // Keep its text for NSIS, but let our buffered WM_PAINT draw it.
    if (!surface->progress && msg == WM_SETTEXT && IsWindowVisible(hwnd)) {
        LRESULT result;
        DefWindowProcW(hwnd, WM_SETREDRAW, FALSE, 0);
        result = DefSubclassProc(hwnd, msg, wp, lp);
        DefWindowProcW(hwnd, WM_SETREDRAW, TRUE, 0);
        InvalidateRect(hwnd, NULL, FALSE);
        return result;
    }
    if (msg == WM_ERASEBKGND) return 1;
    if (msg == WM_PAINT) {
        PAINTSTRUCT paint; HDC dc = BeginPaint(hwnd, &paint);
        paint_surface(hwnd, dc, surface); EndPaint(hwnd, &paint); return 0;
    }
    if (msg == WM_PRINTCLIENT) { paint_surface(hwnd, (HDC)wp, surface); return 0; }
    if (surface->progress && msg == WM_TIMER && wp == 37) {
        double delta = surface->target - surface->displayed;
        surface->displayed += delta * 0.35;
        if (fabs(delta) < 0.001) { surface->displayed = surface->target; KillTimer(hwnd, 37); }
        InvalidateRect(hwnd, NULL, FALSE); return 0;
    }
    {
        LRESULT result = DefSubclassProc(hwnd, msg, wp, lp);
        if (surface->progress && (msg == PBM_SETPOS || msg == PBM_DELTAPOS || msg == PBM_STEPIT || msg == PBM_SETRANGE || msg == PBM_SETRANGE32)) {
            PBRANGE range; int position = (int)SendMessage(hwnd, PBM_GETPOS, 0, 0);
            SendMessage(hwnd, PBM_GETRANGE, FALSE, (LPARAM)&range);
            surface->target = range.iHigh > range.iLow ? (double)(position - range.iLow) / (range.iHigh - range.iLow) : 0;
            surface->target = max(0, min(1, surface->target));
            if (!SetTimer(hwnd, 37, 16, NULL)) { surface->displayed = surface->target; InvalidateRect(hwnd, NULL, FALSE); }
        }
        return result;
    }
}
static void surface(HWND hwnd, COLORREF bg, COLORREF fg, COLORREF track, BOOL progress, HICON icon) {
    Surface *value = HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(Surface));
    if (!value) { if (icon) DestroyIcon(icon); return; }
    value->background = bg; value->foreground = fg; value->track = track; value->progress = progress; value->icon = icon;
    if (!SetWindowSubclass(hwnd, surface_proc, 2, (DWORD_PTR)value)) { HeapFree(GetProcessHeap(), 0, value); if (icon) DestroyIcon(icon); }
    InvalidateRect(hwnd, NULL, FALSE);
}
static void place(HWND hwnd, int dpi, int x, int y, int width, int height) {
    SetWindowPos(hwnd, NULL, MulDiv(x,dpi,96), MulDiv(y,dpi,96), MulDiv(width,dpi,96), MulDiv(height,dpi,96),
        SWP_NOACTIVATE | SWP_NOZORDER | SWP_FRAMECHANGED | SWP_SHOWWINDOW);
}
__declspec(dllexport) void __cdecl Label(HWND parent, int capacity, WCHAR *variables, stack_t **stack, void *extra) {
    HWND hwnd = (HWND)(INT_PTR)pop_int(stack); int dark = pop_int(stack), role = pop_int(stack);
    COLORREF background = dark ? RGB(28,29,36) : RGB(236,239,244);
    COLORREF foreground = dark ? RGB(241,242,246) : RGB(27,28,34);
    (void)parent; (void)capacity; (void)variables; (void)extra;
    if (role == 1) foreground = dark ? RGB(169,173,187) : RGB(91,95,109);
    if (role == 2) foreground = dark ? RGB(122,126,143) : RGB(128,132,143);
    surface(hwnd, background, foreground, 0, FALSE, NULL);
}
__declspec(dllexport) void __cdecl ProgressPage(HWND parent, int capacity, WCHAR *variables, stack_t **stack, void *extra) {
    HWND page = (HWND)(INT_PTR)pop_int(stack), host = (HWND)(INT_PTR)pop_int(stack);
    int dpi = pop_int(stack), dark = pop_int(stack);
    HFONT title_font = (HFONT)(INT_PTR)pop_int(stack), small_font = (HFONT)(INT_PTR)pop_int(stack);
    WCHAR title[256], icon_path[1024]; RECT rect; COLORREF bg = dark ? RGB(28,29,36) : RGB(236,239,244);
    COLORREF ink = dark ? RGB(241,242,246) : RGB(27,28,34), dim = dark ? RGB(122,126,143) : RGB(128,132,143);
    COLORREF accent = dark ? RGB(76,194,255) : RGB(0,103,192), track = dark ? RGB(51,53,63) : RGB(213,217,226);
    HWND status, bar, label, logo; int ids[] = {1016,1027,1031,1037}; unsigned int i;
    (void)parent; (void)capacity; (void)variables; (void)extra;
    pop_text(stack, title, 256); pop_text(stack, icon_path, 1024);
    GetClientRect(host, &rect); SetWindowPos(page, NULL, 0, 0, rect.right, rect.bottom, SWP_NOZORDER | SWP_NOACTIVATE);
    for (i = 0; i < sizeof(ids)/sizeof(ids[0]); i++) ShowWindow(GetDlgItem(page, ids[i]), SW_HIDE);
    label = CreateWindowW(L"STATIC", title, WS_CHILD | WS_VISIBLE | SS_CENTER, 0,0,1,1, page, NULL, NULL, NULL);
    SendMessage(label, WM_SETFONT, (WPARAM)title_font, 0); place(label,dpi,24,146,452,36); surface(label,bg,ink,0,FALSE,NULL);
    logo = CreateWindowW(L"STATIC", L"", WS_CHILD | WS_VISIBLE,0,0,1,1,page,NULL,NULL,NULL);
    place(logo,dpi,218,70,64,64); surface(logo,bg,0,0,FALSE,(HICON)LoadImageW(NULL,icon_path,IMAGE_ICON,MulDiv(64,dpi,96),MulDiv(64,dpi,96),LR_LOADFROMFILE));
    status = GetDlgItem(page,1006); SendMessage(status,WM_SETFONT,(WPARAM)small_font,0);
    SetWindowLongPtr(status,GWL_STYLE,(GetWindowLongPtr(status,GWL_STYLE) & ~31L) | SS_CENTER | SS_PATHELLIPSIS);
    place(status,dpi,24,216,452,20); surface(status,bg,dim,0,FALSE,NULL);
    bar = GetDlgItem(page,1004); SetWindowLongPtr(bar,GWL_EXSTYLE,0);
    SetWindowLongPtr(bar,GWL_STYLE,(GetWindowLongPtr(bar,GWL_STYLE) & ~(LONG_PTR)WS_BORDER) | PBS_SMOOTH);
    place(bar,dpi,75,200,350,4); surface(bar,bg,accent,track,TRUE,NULL);
}

static BOOL CALLBACK close_window(HWND hwnd, LPARAM data) {
    DWORD pid; GetWindowThreadProcessId(hwnd, &pid);
    if (pid == (DWORD)data) PostMessageW(hwnd, WM_CLOSE, 0, 0);
    return TRUE;
}
__declspec(dllexport) void __cdecl StopApplication(HWND parent, int capacity, WCHAR *variables, stack_t **stack, void *extra) {
    WCHAR target[32768], path[32768]; PROCESSENTRY32W entry; HANDLE snapshot; DWORD error = 0;
    (void)parent; (void)variables; (void)extra;
    pop_text(stack,target,32768); snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS,0);
    if (snapshot == INVALID_HANDLE_VALUE) { push_int(stack,capacity,GetLastError()); return; }
    entry.dwSize = sizeof(entry);
    if (Process32FirstW(snapshot,&entry)) do {
        HANDLE process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE,FALSE,entry.th32ProcessID);
        DWORD length = 32768;
        if (!process) continue;
        if (QueryFullProcessImageNameW(process,0,path,&length) && !_wcsicmp(target,path)) {
            EnumWindows(close_window,(LPARAM)entry.th32ProcessID);
            if (WaitForSingleObject(process,750) == WAIT_TIMEOUT) {
                HANDLE terminate = OpenProcess(PROCESS_TERMINATE,FALSE,entry.th32ProcessID);
                if (!terminate || !TerminateProcess(terminate,0)) error = GetLastError();
                if (terminate) CloseHandle(terminate);
                if (!error && WaitForSingleObject(process,3000) != WAIT_OBJECT_0) error = ERROR_TIMEOUT;
            }
        }
        CloseHandle(process);
    } while (!error && Process32NextW(snapshot,&entry));
    CloseHandle(snapshot); push_int(stack,capacity,error);
}

__declspec(dllexport) void __cdecl Apply(HWND parent, int string_size, WCHAR *variables, stack_t **stack, void *extra) {
    (void)parent; (void)string_size; (void)variables; (void)extra;
    HWND control = (HWND)(INT_PTR)pop_int(stack);
    Style *style = HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(Style));
    if (!style) return;
    style->radius = pop_int(stack);
    style->foreground = (COLORREF)pop_int(stack);
    style->accent = (COLORREF)pop_int(stack);
    style->background = (COLORREF)pop_int(stack);
    if (!SetWindowSubclass(control, button_proc, 1, (DWORD_PTR)style)) {HeapFree(GetProcessHeap(), 0, style); return;}
    InvalidateRect(control, NULL, TRUE);
}
