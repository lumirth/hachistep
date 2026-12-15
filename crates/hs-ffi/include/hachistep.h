/* hachistep for native frontends. Build crates/hs-ffi for libhachistep.
 *
 * A walker handle owns a machine and its queued inputs, infrared link and
 * audio stream. Time is in microseconds since the machine's power-on. Calls
 * returning int32_t give HS_OK or a negative status; hs_last_error describes
 * the latest failure on the calling thread. Retail functions need the retail
 * firmware (HS_NOT_RETAIL otherwise). Handles are not thread-safe. */
#ifndef HACHISTEP_H
#define HACHISTEP_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#define HS_OK 0
#define HS_ERROR (-1)
/* The walker is awake or busy; hs_settle brings it to rest. */
#define HS_NOT_AT_REST (-2)
#define HS_NOT_RETAIL (-3)

#define HS_BUTTON_LEFT 1
#define HS_BUTTON_CENTER 2
#define HS_BUTTON_RIGHT 4
#define HS_DISPLAY_WIDTH 96
#define HS_DISPLAY_HEIGHT 64

typedef struct HsWalker HsWalker;
/* Steps the walker already holds for each recent hour of its clock. Keep its
 * encoding beside the save. */
typedef struct HsLedger HsLedger;

/* Bytes owned by hachistep; release with hs_bytes_free. */
typedef struct {
  uint8_t *data;
  size_t len;
} HsBytes;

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

/* Steps counted during one hour of the walker's clock. */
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

/* Boot a walker from firmware and EEPROM images, as inserting a battery. */
int32_t hs_walker_new(const uint8_t *firmware, size_t firmware_len,
                      const uint8_t *eeprom, size_t eeprom_len, HsWalker **out);
/* Resume exactly from hs_snapshot bytes made by the same hachistep version. */
int32_t hs_walker_resume(const uint8_t *snapshot, size_t len, HsWalker **out);
/* Carry a walker from hs_portable bytes, made by any version, into a new
 * machine running firmware. Retail only. */
int32_t hs_walker_carry(const uint8_t *firmware, size_t firmware_len,
                        const uint8_t *portable, size_t portable_len,
                        HsWalker **out);
void hs_walker_free(HsWalker *walker);

uint64_t hs_now_us(const HsWalker *walker);
/* Queue input from at_us, or now if earlier. Levels hold until changed. */
int32_t hs_buttons(HsWalker *walker, uint64_t at_us, uint8_t mask);
/* Specific force in micro-g, including gravity; 1000000 on z is level. */
int32_t hs_acceleration(HsWalker *walker, uint64_t at_us, int32_t x, int32_t y,
                        int32_t z);
int32_t hs_run_until(HsWalker *walker, uint64_t end_us);

/* Row-major 96x64 shades from 0 (clear) to 255 (darkest). */
int32_t hs_display(const HsWalker *walker, uint8_t *pixels);
bool hs_display_on(const HsWalker *walker);
/* The LCD's electronic-volume setting, 0..63, set by the firmware's contrast
 * option. Map it to your panel's darkness; hs_display already shows duty. */
uint8_t hs_display_contrast(const HsWalker *walker);
/* Render the buzzer from now on; hs_audio_take returns up to cap samples.
 * Up to one second waits; older samples are dropped. */
int32_t hs_audio_start(HsWalker *walker, uint32_t sample_rate);
size_t hs_audio_take(HsWalker *walker, int16_t *samples, size_t cap);
/* Whether the EEPROM finished a write since the last call. */
bool hs_saved(HsWalker *walker);

/* Infrared as bytes at 115200 baud. Received bytes go out from now. Sent
 * bytes come in bursts that ended when the walker's line fell idle: the next
 * burst's length is returned, and copied and removed only if it fits. */
int32_t hs_ir_receive(HsWalker *walker, const uint8_t *data, size_t len);
size_t hs_ir_send(HsWalker *walker, uint8_t *buf, size_t cap);

int32_t hs_snapshot(const HsWalker *walker, HsBytes *out);
/* What survives removing the battery: the EEPROM image. */
int32_t hs_eeprom(const HsWalker *walker, HsBytes *out);
/* A resting retail walker for hs_walker_carry. */
int32_t hs_portable(const HsWalker *walker, HsBytes *out);

int32_t hs_walk(const HsWalker *walker, HsWalk *out);
/* Run without new input until the walker rests, at most limit_ms. */
int32_t hs_settle(HsWalker *walker, uint32_t limit_ms);
/* Bring a resting walker to clock, adding steps in counted (hourly totals) that
 * ledger lacks, as the firmware would have kept them. Repeating the same
 * totals adds nothing. out may be NULL. */
int32_t hs_catch_up(HsWalker *walker, uint32_t clock, const HsHourSteps *counted,
                    size_t count, HsLedger *ledger, HsCatchUp *out);

HsLedger *hs_ledger_new(void);
int32_t hs_ledger_decode(const uint8_t *data, size_t len, HsLedger **out);
int32_t hs_ledger_encode(const HsLedger *ledger, HsBytes *out);
/* Record the steps the walker counted itself this hour; call after runs. */
int32_t hs_ledger_observe(HsLedger *ledger, const HsWalker *walker);
void hs_ledger_free(HsLedger *ledger);

#endif
