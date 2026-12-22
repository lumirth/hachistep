/* hachistep for native frontends. Build crates/hs-ffi for libhachistep.
 *
 * Each function mirrors one in hs-core, hs-ir or hs-retail (see docs/api.md).
 * A machine handle owns only the walker; the frontend keeps its inputs, its
 * events, audio and links. Times are nanoseconds on the machine's clock: a new
 * machine starts at 0, a loaded save state at one second. Calls returning
 * int32_t give HS_OK or a negative status; hs_last_error describes the latest
 * failure on the calling thread. Handles are not thread-safe. */
#ifndef HACHISTEP_H
#define HACHISTEP_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#define HS_OK 0
#define HS_ERROR (-1)
/* Work is under way: a save state can't be captured yet, or a retail walker
 * isn't at rest. Run on and try again. */
#define HS_BUSY (-2)
#define HS_NOT_RETAIL (-3)
#define HS_CORRUPT (-4)     /* a damaged save state */
#define HS_UNSUPPORTED (-5) /* an intact save state this version cannot load */

#define HS_BUTTON_LEFT 1
#define HS_BUTTON_CENTER 2
#define HS_BUTTON_RIGHT 4
#define HS_DISPLAY_WIDTH 96
#define HS_DISPLAY_HEIGHT 64

/* Memories, for hs_read, hs_edit and nonvolatile events. */
enum {
  HS_DOMAIN_FLASH,
  HS_DOMAIN_RAM,
  HS_DOMAIN_EEPROM,
  HS_DOMAIN_EEPROM_STATUS,
  HS_DOMAIN_SENSOR_NONVOLATILE,
  HS_DOMAIN_LCD_RAM,
  HS_DOMAIN_LCD_ICONS,
};

typedef struct HsMachine HsMachine;
typedef struct HsAudio HsAudio;
typedef struct HsIrDecoder HsIrDecoder;
typedef struct HsIrEncoder HsIrEncoder;

/* Bytes owned by hachistep; release with hs_bytes_free. */
typedef struct {
  uint8_t *data;
  size_t len;
} HsBytes;

/* An input from at_ns; levels hold until changed. Inputs passed to one run
 * are in time order, at or after the machine's time. */
enum {
  HS_INPUT_POWER,       /* value[0]: board supply connected */
  HS_INPUT_BUTTONS,     /* value[0]: HS_BUTTON_* mask */
  HS_INPUT_ACCELERATION, /* value: x, y, z in micro-g with gravity; 1000000 on z is level */
  HS_INPUT_SUPPLY,      /* value[0]: millivolts */
  HS_INPUT_TEMPERATURE, /* value[0]: millidegrees Celsius */
  HS_INPUT_INFRARED,    /* value[0]: light on the receiver */
  HS_INPUT_RESET,       /* value[0]: RES pin level */
  HS_INPUT_NMI,         /* value[0]: NMI pin level */
};
typedef struct {
  uint64_t at_ns;
  uint32_t kind;
  int32_t value[3];
} HsInput;

enum {
  HS_EVENT_POWER,          /* value[0]: on */
  HS_EVENT_LCD_WRITE,      /* page, column byte, value */
  HS_EVENT_LCD_CONTROL,    /* command, parameter, whether it has one */
  HS_EVENT_BUZZER,         /* drive: 0 negative, 1 neutral, 2 positive */
  HS_EVENT_INFRARED,       /* value[0]: emitting */
  HS_EVENT_NV_BYTE,        /* domain, offset, value */
  HS_EVENT_NV_COMMIT,      /* domain, offset, length */
  HS_EVENT_NV_INTERRUPTED, /* domain, offset, length */
  HS_EVENT_RESET,          /* value[0]: by the watchdog */
};
typedef struct {
  uint64_t at_ns;
  uint32_t kind;
  uint32_t value[3];
} HsEvent;
/* Receives every event in time order. With HS_RUN_STOPS, returning nonzero
 * ends the run once the event's instant is complete. */
typedef int32_t (*HsEventFn)(void *context, const HsEvent *event);
#define HS_RUN_STOPS 1
/* Set on every hs_run_until call during live retail play. A short tap or
 * gap can stay on the pins until sampled. A raw run cancels pending taps.
 * To release on focus loss, send zero buttons in a raw run. */
#define HS_RUN_LIVE_BUTTONS 2

typedef struct {
  uint64_t now_ns;
  /* Inputs the run took; pass the rest to the next. */
  size_t inputs_consumed;
  /* The event callback ended the run before the horizon. */
  bool stopped;
} HsRunResult;

typedef struct {
  /* Include the flash (the default), so the state alone is a whole walker. */
  bool flash;
  bool has_wall;
  int64_t unix_millis;
  int16_t utc_offset_minutes;
} HsSaveOptions;

typedef struct {
  uint8_t firmware_sha256[32];
  bool flash;
  bool has_wall;
  int64_t unix_millis;
  int16_t utc_offset_minutes;
} HsSaveStateInfo;

typedef struct {
  bool power;
  uint8_t buttons;
  int32_t acceleration[3];
  uint16_t supply_millivolts;
  int32_t temperature_millicelsius;
  bool infrared;
} HsInputs;

typedef struct {
  uint8_t seconds, minutes, hours, day_of_week;
  bool pm;
  uint64_t since_second_ns;
} HsCalendar;

typedef void (*HsSamplesFn)(void *context, const int16_t *samples, size_t count);

typedef struct {
  /* The walker's clock in seconds; its hour is clock / 3600. */
  uint32_t clock;
  uint32_t total_steps;
  uint32_t today_steps;
  uint32_t hour_steps;
  uint32_t watts;
  uint32_t days;
  uint32_t elapsed_hours;
  /* Steps on each previous day, most recent first. */
  uint32_t history[7];
  bool registered;
  bool has_pokemon;
} HsWalk;

/* Steps the walker hasn't seen, counted during one hour of its clock. */
typedef struct {
  uint32_t hour;
  uint32_t steps;
} HsHourSteps;

typedef struct {
  uint32_t hours;
  uint32_t days;
  uint32_t steps;
} HsCatchUp;

/* Copy the last error, NUL-terminated, into buf; return its full length. */
size_t hs_last_error(char *buf, size_t cap);
void hs_bytes_free(HsBytes bytes);

/* Boot from firmware and EEPROM images, as inserting a battery. */
int32_t hs_machine_new(const uint8_t *firmware, size_t firmware_len,
                       const uint8_t *eeprom, size_t eeprom_len, HsMachine **out);
/* Load a save state. firmware may be NULL when the state holds its flash. */
int32_t hs_machine_load(const uint8_t *state, size_t len, const uint8_t *firmware,
                        size_t firmware_len, HsMachine **out);
/* An independent copy of a walker at this instant, work in progress included,
 * for undo or lookahead. Persist walkers as save states instead. */
int32_t hs_machine_clone(const HsMachine *machine, HsMachine **out);
void hs_machine_free(HsMachine *machine);
uint64_t hs_now_ns(const HsMachine *machine);

/* Run to end_ns. on_event may be NULL. out may be NULL. */
int32_t hs_run_until(HsMachine *machine, uint64_t end_ns, const HsInput *inputs,
                     size_t count, HsEventFn on_event, void *context, uint32_t flags,
                     HsRunResult *out);

/* Capture a save state (docs/save-state.md). HS_BUSY partway through an
 * instruction; options may be NULL for the defaults. */
int32_t hs_save_state(const HsMachine *machine, const HsSaveOptions *options,
                      HsBytes *out);
/* Finish the instruction under way, applying inputs due meanwhile, and capture
 * a save state at its end. result says how far the machine ran, also on
 * failure. */
int32_t hs_capture(HsMachine *machine, const HsInput *inputs, size_t count,
                   HsEventFn on_event, void *context, uint32_t flags,
                   const HsSaveOptions *options, HsRunResult *result, HsBytes *out);
int32_t hs_save_state_inspect(const uint8_t *state, size_t len, HsSaveStateInfo *out);
/* Read an application's own chunk, empty when the state has none. A tag is four
 * lowercase letters, such as the desktop's "desk". */
int32_t hs_state_chunk(const uint8_t *state, size_t len, const char *tag, HsBytes *out);
/* Copy a state with that chunk replaced; an empty payload removes it. */
int32_t hs_state_with_chunk(const uint8_t *state, size_t len, const char *tag,
                            const uint8_t *payload, size_t payload_len, HsBytes *out);

int32_t hs_read(const HsMachine *machine, uint32_t domain, size_t offset,
                uint8_t *buf, size_t len);
int32_t hs_edit(HsMachine *machine, uint32_t domain, size_t offset,
                const uint8_t *data, size_t len);
int32_t hs_inputs(const HsMachine *machine, HsInputs *out);
/* Row-major 96x64 shades from 0 (clear) to 255 (darkest). */
int32_t hs_display(const HsMachine *machine, uint8_t *pixels);
bool hs_display_on(const HsMachine *machine);
/* The LCD's electronic-volume setting, 0..63. Map it to your panel's
 * darkness; hs_display already shows duty. */
uint8_t hs_display_contrast(const HsMachine *machine);
int32_t hs_rtc(const HsMachine *machine, HsCalendar *out);
int32_t hs_set_rtc(HsMachine *machine, const HsCalendar *calendar);

/* Buzzer audio from the machine's time: feed it every buzzer event, then
 * advance it to each run's end, silence included. */
int32_t hs_audio_new(const HsMachine *machine, uint32_t sample_rate, HsAudio **out);
int32_t hs_audio_event(HsAudio *audio, const HsEvent *event, HsSamplesFn on_samples,
                       void *context);
int32_t hs_audio_advance(HsAudio *audio, uint64_t end_ns, HsSamplesFn on_samples,
                         void *context);
void hs_audio_free(HsAudio *audio);

/* Infrared as bytes at 115200 baud. The decoder takes the walker's emitter
 * edges and returns each burst of bytes once the line has been idle; burst is
 * empty until then. */
int32_t hs_ir_decoder_new(HsIrDecoder **out);
int32_t hs_ir_decoder_edge(HsIrDecoder *decoder, uint64_t at_ns, bool emitting,
                           HsBytes *burst);
int32_t hs_ir_decoder_burst(HsIrDecoder *decoder, uint64_t now_ns, HsBytes *burst);
/* Whether a byte or burst is still arriving. */
bool hs_ir_decoder_busy(const HsIrDecoder *decoder);
void hs_ir_decoder_free(HsIrDecoder *decoder);
/* The encoder turns bytes into light inputs for a receiving walker, sent from
 * at_ns or after its previous bytes. inputs needs room for 18 per byte. */
int32_t hs_ir_encoder_new(HsIrEncoder **out);
int32_t hs_ir_encoder_bytes(HsIrEncoder *encoder, uint64_t at_ns, const uint8_t *data,
                            size_t len, HsInput *inputs, size_t cap, size_t *count);
/* Send nothing before at_ns, so the next bytes start a separate burst. */
void hs_ir_encoder_hold(HsIrEncoder *encoder, uint64_t at_ns);
void hs_ir_encoder_free(HsIrEncoder *encoder);

/* Retail firmware only (HS_NOT_RETAIL otherwise). */
int32_t hs_walk(const HsMachine *machine, HsWalk *out);
/* HS_OK when the walker rests: asleep, display off, nothing under way. */
int32_t hs_at_rest(const HsMachine *machine);
/* Run without input until the walker rests (HS_OK) or end_ns passes (HS_BUSY),
 * discarding events. A held button or an open menu keeps it from resting. */
int32_t hs_run_to_rest(HsMachine *machine, uint64_t end_ns);
/* Bring a resting walker to clock, adding steps it hasn't seen, as the
 * firmware would have kept them. Late steps go to the day they were taken.
 * Calling again with the same steps adds them again. out may be NULL. */
int32_t hs_catch_up(HsMachine *machine, uint32_t clock, const HsHourSteps *steps,
                    size_t count, HsCatchUp *out);
/* Set a resting walker's clock, forward or back, as a link with the game does.
 * No hours or days pass. */
int32_t hs_set_clock(HsMachine *machine, uint32_t clock);

#endif
