/* Drive two retail walkers through the C interface alone:
 *
 *   cargo build --release -p hs-ffi
 *   cc -std=c11 -I crates/hs-ffi/include crates/hs-ffi/examples/walker.c \
 *      target/release/libhachistep.a -o walker
 *   ./walker FIRMWARE EEPROM
 *
 * The EEPROM needs a walking Pokemon. The walkers play together with their
 * light carried as bytes; then one rests, is carried and resumed, and catches
 * up three days with a phone's hourly counts, twice. */
#include "hachistep.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static uint8_t *load(const char *path, size_t *len) {
  FILE *f = fopen(path, "rb");
  if (!f) { perror(path); exit(2); }
  fseek(f, 0, SEEK_END);
  *len = (size_t)ftell(f);
  rewind(f);
  uint8_t *data = malloc(*len);
  if (fread(data, 1, *len, f) != *len) { perror(path); exit(2); }
  fclose(f);
  return data;
}

static void check(int32_t status, const char *what) {
  if (status != HS_OK) {
    char message[256];
    hs_last_error(message, sizeof message);
    fprintf(stderr, "%s: %d %s\n", what, status, message);
    exit(1);
  }
}

static void checksum(uint8_t *data, size_t start, size_t len) {
  uint8_t sum = 1;
  for (size_t i = 0; i < len; i++) sum += data[start + i];
  data[start + len] = sum;
}

/* A save with its own identity and an empty peer history. */
static uint8_t *peer_image(const uint8_t *source, size_t len, uint8_t id) {
  uint8_t *data = malloc(len);
  memcpy(data, source, len);
  size_t ids[] = {0x83, 0x183}, statuses[] = {0xed, 0x1ed};
  for (int i = 0; i < 2; i++) {
    memset(data + ids[i], id, 40);
    checksum(data, ids[i], 40);
    memset(data + statuses[i] + 16, id, 40);
    checksum(data, statuses[i], 104);
  }
  memset(data + 0xcc08, id, 40);
  memset(data + 0xdc00, 0xff, 548 * 11);
  return data;
}

static bool same(const HsWalk *a, const HsWalk *b) {
  return a->clock == b->clock && a->total_steps == b->total_steps &&
         a->today_steps == b->today_steps && a->hour_steps == b->hour_steps &&
         a->watts == b->watts && a->days == b->days &&
         a->elapsed_hours == b->elapsed_hours &&
         memcmp(a->history, b->history, sizeof a->history) == 0 &&
         a->registered == b->registered && a->has_pokemon == b->has_pokemon;
}

static void press(HsWalker *w, uint64_t ms) {
  check(hs_buttons(w, ms * 1000, HS_BUTTON_CENTER), "press");
  check(hs_buttons(w, (ms + 250) * 1000, 0), "release");
}

static bool recorded(HsWalker *w, uint8_t id) {
  HsBytes eeprom;
  check(hs_eeprom(w, &eeprom), "eeprom");
  bool ok = true;
  for (size_t i = 0; i < 40; i++) ok &= eeprom.data[0xdc00 + 548 + 8 + i] == id;
  hs_bytes_free(eeprom);
  return ok;
}

int main(int argc, char **argv) {
  if (argc != 3) { fprintf(stderr, "usage: walker FIRMWARE EEPROM\n"); return 2; }
  size_t firmware_len, eeprom_len;
  uint8_t *firmware = load(argv[1], &firmware_len);
  uint8_t *source = load(argv[2], &eeprom_len);
  uint8_t ids[2] = {0x21, 0x42};
  HsWalker *w[2];
  for (int i = 0; i < 2; i++) {
    uint8_t *image = peer_image(source, eeprom_len, ids[i]);
    check(hs_walker_new(firmware, firmware_len, image, eeprom_len, &w[i]), "new");
    free(image);
  }
  check(hs_audio_start(w[0], 48000), "audio");
  press(w[0], 4500); press(w[0], 5000);
  press(w[1], 4550); press(w[1], 5050);
  uint8_t burst[4096];
  size_t bytes = 0, samples = 0;
  int16_t pcm[4800];
  for (uint64_t t = 16000; t <= 12000000; t += 16000) { /* 60 Hz frames */
    for (int i = 0; i < 2; i++) check(hs_run_until(w[i], t), "run");
    for (int i = 0; i < 2; i++) {
      size_t n;
      while ((n = hs_ir_send(w[i], burst, sizeof burst)) != 0) {
        check(hs_ir_receive(w[1 - i], burst, n), "receive");
        bytes += n;
      }
    }
    samples += hs_audio_take(w[0], pcm, 4800);
  }
  bool played = recorded(w[0], ids[1]) && recorded(w[1], ids[0]);
  printf("peer play: %s, %zu bytes, %zu audio samples, saved %d, contrast %u\n",
         played ? "each walker recorded the other" : "FAILED", bytes, samples,
         hs_saved(w[0]), hs_display_contrast(w[0]));

  HsWalker *a = w[0];
  check(hs_settle(a, 400000), "settle");
  HsWalk before, carried_walk, resumed_walk, after, again_walk;
  check(hs_walk(a, &before), "walk");
  HsBytes portable, snapshot;
  check(hs_portable(a, &portable), "portable");
  check(hs_snapshot(a, &snapshot), "snapshot");
  HsWalker *carried, *resumed;
  check(hs_walker_carry(firmware, firmware_len, portable.data, portable.len, &carried), "carry");
  check(hs_walker_resume(snapshot.data, snapshot.len, &resumed), "resume");
  hs_bytes_free(portable);
  hs_bytes_free(snapshot);
  check(hs_walk(carried, &carried_walk), "walk");
  check(hs_walk(resumed, &resumed_walk), "walk");
  bool kept = same(&before, &carried_walk) && same(&before, &resumed_walk);

  HsLedger *ledger = hs_ledger_new();
  uint32_t hour = before.clock / 3600;
  HsHourSteps counted[] = {{hour + 1, 1200}, {hour + 30, 4321}, {hour + 71, 77}};
  uint32_t target = (hour + 72) * 3600 + 15;
  HsCatchUp result, again;
  check(hs_catch_up(carried, target, counted, 3, ledger, &result), "catch up");
  check(hs_walk(carried, &after), "walk");
  check(hs_catch_up(carried, target, counted, 3, ledger, &again), "catch up again");
  check(hs_walk(carried, &again_walk), "walk");
  HsBytes encoded;
  check(hs_ledger_encode(ledger, &encoded), "ledger");
  printf("carried and resumed: %s; caught up %u hours, %u days, %u steps "
         "(again %u): %u total, %u watts, history %u %u %u; ledger %zu bytes\n",
         kept ? "same walk" : "DIFFERENT", result.hours, result.days, result.steps,
         again.steps, after.total_steps, after.watts, after.history[0],
         after.history[1], after.history[2], encoded.len);
  hs_bytes_free(encoded);
  hs_ledger_free(ledger);
  bool idempotent = again.steps == 0 && same(&after, &again_walk);
  hs_walker_free(carried);
  hs_walker_free(resumed);
  hs_walker_free(w[0]);
  hs_walker_free(w[1]);
  free(firmware);
  free(source);
  return played && kept && result.steps == 5598 && idempotent ? 0 : 1;
}
