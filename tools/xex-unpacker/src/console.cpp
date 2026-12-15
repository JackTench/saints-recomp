// console.cpp - see console.hpp.
#include "console.hpp"

#include <algorithm>
#include <chrono>
#include <cstdarg>
#include <cstdio>
#include <cstdlib>

#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <io.h>
#include <windows.h>
#ifndef ENABLE_VIRTUAL_TERMINAL_PROCESSING
#define ENABLE_VIRTUAL_TERMINAL_PROCESSING 0x0004
#endif
#else
#include <sys/ioctl.h>
#include <unistd.h>
#endif

namespace console {
namespace {

using Clock = std::chrono::steady_clock;

constexpr const char* kReset = "\033[0m";
constexpr const char* kDim = "\033[2m";
constexpr const char* kBold = "\033[1m";
constexpr const char* kRed = "\033[31m";
constexpr const char* kGreen = "\033[32m";
constexpr const char* kYellow = "\033[33m";
constexpr const char* kCyan = "\033[36m";

struct State {
    Config config;
    Clock::time_point start = Clock::now();
    bool stdout_color = false;
    bool stderr_color = false;
    bool bar = false;  // draw a live bar on stderr (stderr is a terminal)

    // Progress.
    bool active = false;
    uint64_t total_bytes = 0;
    uint64_t done_bytes = 0;
    uint64_t total_files = 0;
    uint64_t file_index = 0;
    std::string file_name;
    Clock::time_point progress_start;
    Clock::time_point last_draw;
    size_t drawn_width = 0;  // visible width of the bar currently on screen
    int last_decile = -1;    // non-terminal mode: last 10% step logged
} g;

bool is_terminal(FILE* f) {
#ifdef _WIN32
    return _isatty(_fileno(f)) != 0;
#else
    return isatty(fileno(f)) != 0;
#endif
}

#ifdef _WIN32
bool enable_vt(DWORD which) {
    HANDLE h = GetStdHandle(which);
    DWORD mode = 0;
    if (h == INVALID_HANDLE_VALUE || h == nullptr || !GetConsoleMode(h, &mode)) return false;
    if (mode & ENABLE_VIRTUAL_TERMINAL_PROCESSING) return true;
    return SetConsoleMode(h, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0;
}
#endif

int terminal_width() {
#ifdef _WIN32
    CONSOLE_SCREEN_BUFFER_INFO info;
    if (GetConsoleScreenBufferInfo(GetStdHandle(STD_ERROR_HANDLE), &info))
        return info.srWindow.Right - info.srWindow.Left + 1;
#else
    winsize ws{};
    if (ioctl(fileno(stderr), TIOCGWINSZ, &ws) == 0 && ws.ws_col > 0) return ws.ws_col;
#endif
    return 80;
}

double seconds_since(Clock::time_point t) {
    return std::chrono::duration<double>(Clock::now() - t).count();
}

void clear_bar() {
    if (g.drawn_width == 0) return;
    if (g.stderr_color) {
        std::fputs("\r\033[K", stderr);
    } else {
        std::fputc('\r', stderr);
        for (size_t i = 0; i < g.drawn_width; ++i) std::fputc(' ', stderr);
        std::fputc('\r', stderr);
    }
    std::fflush(stderr);
    g.drawn_width = 0;
}

// Keeps the tail of a path, which is the informative part.
std::string fit_left(const std::string& s, size_t width) {
    if (s.size() <= width) return s;
    if (width <= 3) return std::string(width, '.');
    return "..." + s.substr(s.size() - (width - 3));
}

void draw_bar() {
    const int term = terminal_width();
    const size_t width = term > 1 ? static_cast<size_t>(term - 1) : 79;  // never touch the last column

    const double frac = g.total_bytes ? static_cast<double>(g.done_bytes) / g.total_bytes : 1.0;
    const double secs = seconds_since(g.progress_start);
    const double rate = secs > 0.25 ? g.done_bytes / secs : 0.0;
    const std::string eta =
        rate > 0 ? format_duration((g.total_bytes - g.done_bytes) / rate) : std::string("--:--");

    const std::string stats =
        format(" %5.1f%%  %s / %s  %s/s  ETA %s  [%llu/%llu] ", frac * 100.0,
               format_bytes(g.done_bytes).c_str(), format_bytes(g.total_bytes).c_str(),
               format_bytes(static_cast<uint64_t>(rate)).c_str(), eta.c_str(),
               static_cast<unsigned long long>(g.file_index),
               static_cast<unsigned long long>(g.total_files));

    // Bar gets up to 30 columns, but leave at least 16 for the file name.
    size_t bar_cells = 0;
    if (width > stats.size() + 2 + 16 + 10)
        bar_cells = std::min<size_t>(30, width - stats.size() - 2 - 16);
    const size_t name_room =
        width > stats.size() + (bar_cells ? bar_cells + 2 : 0) ? width - stats.size() - (bar_cells ? bar_cells + 2 : 0) : 0;
    const std::string name = fit_left(g.file_name, name_room);

    std::string line = "\r";
    size_t visible = 0;
    if (bar_cells) {
        const size_t filled = std::min(bar_cells, static_cast<size_t>(frac * bar_cells));
        std::string cells(filled, '=');
        if (filled < bar_cells) cells += '>';
        cells.resize(bar_cells, ' ');
        line += "[";
        if (g.stderr_color) line += kGreen;
        line += cells;
        if (g.stderr_color) line += kReset;
        line += "]";
        visible += bar_cells + 2;
    }
    std::string tail = stats + name;
    if (visible + tail.size() > width) tail.resize(width > visible ? width - visible : 0);
    line += tail;
    visible += tail.size();

    // Pad over any leftovers from a longer previous line.
    if (visible < g.drawn_width) line.append(g.drawn_width - visible, ' ');
    std::fputs(line.c_str(), stderr);
    std::fflush(stderr);
    g.drawn_width = std::max(visible, g.drawn_width);
    g.last_draw = Clock::now();
}

void log_decile() {
    const int decile = g.total_bytes ? static_cast<int>(g.done_bytes * 10 / g.total_bytes) : 10;
    if (decile <= g.last_decile) return;
    g.last_decile = decile;
    if (decile == 0) return;
    const double secs = seconds_since(g.progress_start);
    const double rate = secs > 0 ? g.done_bytes / secs : 0.0;
    log(Level::Info, format("Progress %3d%%  %s / %s  %s/s  ETA %s", decile * 10,
                            format_bytes(g.done_bytes).c_str(), format_bytes(g.total_bytes).c_str(),
                            format_bytes(static_cast<uint64_t>(rate)).c_str(),
                            rate > 0 ? format_duration((g.total_bytes - g.done_bytes) / rate).c_str()
                                     : "--:--"));
}

}  // namespace

void init(const Config& config) {
    g.config = config;
    g.start = Clock::now();

    const bool out_tty = is_terminal(stdout);
    const bool err_tty = is_terminal(stderr);
    const char* no_color = std::getenv("NO_COLOR");
    const bool color_allowed = config.color && !(no_color && *no_color);

#ifdef _WIN32
    SetConsoleOutputCP(CP_UTF8);
    const bool out_vt = out_tty && enable_vt(STD_OUTPUT_HANDLE);
    const bool err_vt = err_tty && enable_vt(STD_ERROR_HANDLE);
#else
    const bool out_vt = out_tty;
    const bool err_vt = err_tty;
#endif
    g.stdout_color = color_allowed && out_vt;
    g.stderr_color = color_allowed && err_vt;
    g.bar = config.progress && err_tty;
}

bool verbose() { return g.config.verbose; }

double elapsed_seconds() { return seconds_since(g.start); }

void log(Level level, const std::string& message) {
    if (level == Level::Debug && !g.config.verbose) return;
    if ((level == Level::Debug || level == Level::Info) && g.config.quiet) return;

    const bool to_err = level == Level::Warn || level == Level::Error;
    FILE* f = to_err ? stderr : stdout;
    const bool color = to_err ? g.stderr_color : g.stdout_color;

    const char* tag = "INFO ";
    const char* tag_color = kCyan;
    const char* text_color = "";
    switch (level) {
        case Level::Debug: tag = "DEBUG"; tag_color = kDim; text_color = kDim; break;
        case Level::Info: break;
        case Level::Success: tag = "OK   "; tag_color = kGreen; text_color = kBold; break;
        case Level::Warn: tag = "WARN "; tag_color = kYellow; text_color = kYellow; break;
        case Level::Error: tag = "ERROR"; tag_color = kRed; text_color = kRed; break;
    }

    const double t = elapsed_seconds();
    const int minutes = static_cast<int>(t / 60);
    const double secs = t - minutes * 60;
    const std::string stamp = format("[%02d:%06.3f]", minutes, secs);

    clear_bar();
    if (color) {
        std::fprintf(f, "%s%s%s %s%s%s %s%s%s\n", kDim, stamp.c_str(), kReset, tag_color, tag, kReset,
                     text_color, message.c_str(), *text_color ? kReset : "");
    } else {
        std::fprintf(f, "%s %s %s\n", stamp.c_str(), tag, message.c_str());
    }
    std::fflush(f);
    if (g.active && g.bar) draw_bar();
}

namespace progress {

void begin(uint64_t total_bytes, uint64_t total_files) {
    g.active = g.config.progress;
    g.total_bytes = total_bytes;
    g.total_files = total_files;
    g.done_bytes = 0;
    g.file_index = 0;
    g.file_name.clear();
    g.progress_start = Clock::now();
    g.last_draw = Clock::time_point{};
    g.last_decile = -1;
    if (g.active && g.bar) draw_bar();
}

void set_file(uint64_t file_index, const std::string& name) {
    g.file_index = file_index;
    g.file_name = name;
}

void advance(uint64_t bytes) {
    g.done_bytes += bytes;
    if (!g.active) return;
    if (g.bar) {
        if (seconds_since(g.last_draw) >= 0.1 || g.done_bytes == g.total_bytes) draw_bar();
    } else {
        log_decile();
    }
}

void end() {
    if (g.active && g.bar) clear_bar();
    g.active = false;
}

}  // namespace progress

std::string format(const char* fmt, ...) {
    va_list args;
    va_start(args, fmt);
    va_list copy;
    va_copy(copy, args);
    const int n = std::vsnprintf(nullptr, 0, fmt, copy);
    va_end(copy);
    std::string out;
    if (n > 0) {
        out.resize(static_cast<size_t>(n) + 1);
        std::vsnprintf(&out[0], out.size(), fmt, args);
        out.resize(static_cast<size_t>(n));
    }
    va_end(args);
    return out;
}

std::string format_bytes(uint64_t bytes) {
    static const char* const units[] = {"B", "KiB", "MiB", "GiB", "TiB"};
    double v = static_cast<double>(bytes);
    int u = 0;
    while (v >= 1024.0 && u < 4) {
        v /= 1024.0;
        ++u;
    }
    return u == 0 ? format("%llu B", static_cast<unsigned long long>(bytes))
                  : format("%.2f %s", v, units[u]);
}

std::string format_duration(double seconds) {
    if (seconds < 0) seconds = 0;
    const auto total = static_cast<unsigned long long>(seconds + 0.5);
    if (total >= 3600)
        return format("%llu:%02llu:%02llu", total / 3600, total / 60 % 60, total % 60);
    return format("%llu:%02llu", total / 60, total % 60);
}

}  // namespace console
