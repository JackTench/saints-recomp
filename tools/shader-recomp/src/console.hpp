// console.hpp - terminal logging and a progress bar, standard library + OS console APIs only.
//
// Log lines go to stdout (debug/info/success) or stderr (warn/error), prefixed
// with the elapsed time and a level tag. When stderr is a terminal a live
// progress bar is drawn on it; log lines are printed above the bar. When it is
// not a terminal (e.g. output piped to a file), progress is logged every 10%.
#pragma once

#include <cstdint>
#include <string>

namespace console {

enum class Level { Debug, Info, Success, Warn, Error };

struct Config {
    bool verbose = false;   // show Debug lines
    bool quiet = false;     // hide Debug/Info lines (Success, Warn, Error still shown)
    bool color = true;      // allow ANSI colours (still off when not a terminal or NO_COLOR is set)
    bool progress = true;   // show progress (bar or periodic lines)
};

void init(const Config& config);

void log(Level level, const std::string& message);
inline void debug(const std::string& m) { log(Level::Debug, m); }
inline void info(const std::string& m) { log(Level::Info, m); }
inline void success(const std::string& m) { log(Level::Success, m); }
inline void warn(const std::string& m) { log(Level::Warn, m); }
inline void error(const std::string& m) { log(Level::Error, m); }

bool verbose();

// Progress over a byte total. Only one progress run is active at a time.
namespace progress {
void begin(uint64_t total_bytes, uint64_t total_files);
void set_file(uint64_t file_index, const std::string& name);  // 1-based index
void advance(uint64_t bytes);                                 // redraw is throttled
void end();                                                   // removes the bar
}  // namespace progress

// Formatting helpers.
std::string format(const char* fmt, ...)
#if defined(__GNUC__) || defined(__clang__)
    __attribute__((format(printf, 1, 2)))
#endif
    ;
std::string format_bytes(uint64_t bytes);
std::string format_duration(double seconds);
double elapsed_seconds();

}  // namespace console
