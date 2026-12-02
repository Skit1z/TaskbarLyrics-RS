// Native NSIS buttons: keep keyboard, focus and click semantics; paint a rounded surface.
#define _WIN32_WINNT 0x0601
#include <windows.h>
#include <commctrl.h>
#include <stdlib.h>

typedef struct stack_t { struct stack_t *next; WCHAR text[1]; } stack_t;
typedef struct { COLORREF background, accent, foreground; int radius; BOOL hover; } Style;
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
    if (msg == WM_PAINT) {
        PAINTSTRUCT paint; HDC dc = BeginPaint(hwnd, &paint); RECT rect; GetClientRect(hwnd, &rect);
        int width = rect.right, height = rect.bottom;
        if (width > 0 && height > 0) {
            // Supersampling provides smooth corners without a window region or an external graphics runtime.
            HDC memory = CreateCompatibleDC(dc); HBITMAP bitmap = CreateCompatibleBitmap(dc, width * 4, height * 4);
            HGDIOBJ previous = SelectObject(memory, bitmap);
            RECT large = {0, 0, width * 4, height * 4};
            HBRUSH background = CreateSolidBrush(style->background); FillRect(memory, &large, background); DeleteObject(background);
            COLORREF color = style->accent; LRESULT state = SendMessage(hwnd, BM_GETSTATE, 0, 0);
            if (!IsWindowEnabled(hwnd)) color = RGB(128,128,128);
            else if (state & BST_PUSHED) color = RGB(GetRValue(color)*85/100, GetGValue(color)*85/100, GetBValue(color)*85/100);
            else if (style->hover) color = RGB(GetRValue(color)+(255-GetRValue(color))/10, GetGValue(color)+(255-GetGValue(color))/10, GetBValue(color)+(255-GetBValue(color))/10);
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
        }
        EndPaint(hwnd, &paint); return 0;
    }
    LRESULT result = DefSubclassProc(hwnd, msg, wp, lp);
    if (msg == WM_SETFOCUS || msg == WM_KILLFOCUS || msg == BM_SETSTATE || msg == WM_ENABLE || msg == WM_UPDATEUISTATE)
        InvalidateRect(hwnd, NULL, FALSE);
    return result;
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
