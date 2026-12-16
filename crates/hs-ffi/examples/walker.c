/* A frontend loop over the C interface alone, driving two retail walkers:
 *
 *   cargo build --release -p hs-ffi
 *   cc -std=c11 -I crates/hs-ffi/include crates/hs-ffi/examples/walker.c \
 *      target/release/libhachistep.a -o walker
 *   ./walker FIRMWARE EEPROM
 *
 * The EEPROM needs a walking Pokemon. Each frame runs both walkers to the
 * frame's end with their queued inputs, renders buzzer audio and carries each
 * walker's light to the other as bytes. The walkers play together; then one
 * is saved, loaded, and run beside the original; then it rests and catches up
 * three days of a phone's step counts. */
#include "hachistep.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define FRAME_NS 16666667ull
#define MS 1000000ull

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

/* One walker and what its frontend keeps for it. */
typedef struct Frontend {
  HsMachine *machine;
  HsInput *inputs; /* queued, in time order */
  size_t count, cap;
  HsIrDecoder *decoder;
  HsIrEncoder *encoder; /* light arriving from the peer */
  struct Frontend *peer;
  HsAudio *audio;
  size_t samples, bytes_sent, saves;
} Frontend;

static void queue(Frontend *f, const HsInput *inputs, size_t n) {
  if (f->count + n > f->cap) {
    f->cap = (f->count + n) * 2;
    f->inputs = realloc(f->inputs, f->cap * sizeof *f->inputs);
  }
  for (size_t k = 0; k < n; k++) { /* insertion keeps time order */
    size_t i = f->count++;
    while (i > 0 && f->inputs[i - 1].at_ns > inputs[k].at_ns) {
      f->inputs[i] = f->inputs[i - 1];
      i--;
    }
    f->inputs[i] = inputs[k];
  }
}

static void press(Frontend *f, uint64_t at_ns, int32_t mask) {
  HsInput down = {at_ns, HS_INPUT_BUTTONS, {mask, 0, 0}};
  HsInput up = {at_ns + 150 * MS, HS_INPUT_BUTTONS, {0, 0, 0}};
  queue(f, &down, 1);
  queue(f, &up, 1);
}

/* A burst of the walker's light, delivered to its peer as received light. */
static void deliver(Frontend *f, HsBytes burst) {
  if (burst.len == 0 || !f->peer) { hs_bytes_free(burst); return; }
  Frontend *to = f->peer;
  HsInput *pulses = malloc(burst.len * 18 * sizeof *pulses);
  size_t n;
  check(hs_ir_encoder_bytes(to->encoder, hs_now_ns(to->machine), burst.data, burst.len,
                            pulses, burst.len * 18, &n), "encode");
  queue(to, pulses, n);
  f->bytes_sent += burst.len;
  free(pulses);
  hs_bytes_free(burst);
}

static void on_samples(void *context, const int16_t *samples, size_t count) {
  (void)samples;
  ((Frontend *)context)->samples += count;
}

static int32_t on_event(void *context, const HsEvent *e) {
  Frontend *f = context;
  if (e->kind == HS_EVENT_INFRARED) {
    HsBytes burst;
    check(hs_ir_decoder_edge(f->decoder, e->at_ns, e->value[0], &burst), "decode");
    deliver(f, burst);
  } else if (e->kind == HS_EVENT_BUZZER && f->audio) {
    check(hs_audio_event(f->audio, e, on_samples, f), "audio");
  } else if (e->kind == HS_EVENT_NV_COMMIT && e->value[0] == HS_DOMAIN_EEPROM) {
    f->saves++;
  }
  return 0;
}

static void consumed(Frontend *f, size_t n) {
  memmove(f->inputs, f->inputs + n, (f->count - n) * sizeof *f->inputs);
  f->count -= n;
}

static void frame(Frontend *f, uint64_t end_ns) {
  HsRunResult r;
  check(hs_run_until(f->machine, end_ns, f->inputs, f->count, on_event, f, 0, &r), "run");
  consumed(f, r.inputs_consumed);
  if (f->audio) check(hs_audio_advance(f->audio, r.now_ns, on_samples, f), "audio");
  HsBytes burst;
  check(hs_ir_decoder_burst(f->decoder, r.now_ns, &burst), "decode");
  deliver(f, burst);
}

static void open_frontend(Frontend *f, HsMachine *machine) {
  memset(f, 0, sizeof *f);
  f->machine = machine;
  check(hs_ir_decoder_new(&f->decoder), "decoder");
  check(hs_ir_encoder_new(&f->encoder), "encoder");
}

static void close_frontend(Frontend *f) {
  hs_machine_free(f->machine);
  hs_ir_decoder_free(f->decoder);
  hs_ir_encoder_free(f->encoder);
  hs_audio_free(f->audio);
  free(f->inputs);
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

static bool recorded(const HsMachine *m, uint8_t id) {
  uint8_t peer[40];
  check(hs_read(m, HS_DOMAIN_EEPROM, 0xdc00 + 548 + 8, peer, sizeof peer), "read");
  for (size_t i = 0; i < sizeof peer; i++)
    if (peer[i] != id) return false;
  return true;
}

static bool same_walker(const HsMachine *a, const HsMachine *b) {
  uint8_t ra[2048], rb[2048], da[6144], db[6144];
  check(hs_read(a, HS_DOMAIN_RAM, 0, ra, sizeof ra), "read");
  check(hs_read(b, HS_DOMAIN_RAM, 0, rb, sizeof rb), "read");
  check(hs_display(a, da), "display");
  check(hs_display(b, db), "display");
  return memcmp(ra, rb, sizeof ra) == 0 && memcmp(da, db, sizeof da) == 0;
}

static bool same_walk(const HsWalk *a, const HsWalk *b) {
  return a->clock == b->clock && a->total_steps == b->total_steps &&
         a->today_steps == b->today_steps && a->watts == b->watts &&
         a->days == b->days && memcmp(a->history, b->history, sizeof a->history) == 0;
}

int main(int argc, char **argv) {
  if (argc != 3) { fprintf(stderr, "usage: walker FIRMWARE EEPROM\n"); return 2; }
  size_t firmware_len, eeprom_len;
  uint8_t *firmware = load(argv[1], &firmware_len);
  uint8_t *source = load(argv[2], &eeprom_len);

  /* Peer play: two walkers, light carried as bytes. */
  uint8_t ids[2] = {0x21, 0x42};
  Frontend w[2];
  for (int i = 0; i < 2; i++) {
    uint8_t *image = peer_image(source, eeprom_len, ids[i]);
    HsMachine *m;
    check(hs_machine_new(firmware, firmware_len, image, eeprom_len, &m), "new");
    open_frontend(&w[i], m);
    free(image);
  }
  w[0].peer = &w[1];
  w[1].peer = &w[0];
  check(hs_audio_new(w[0].machine, 48000, &w[0].audio), "audio");
  press(&w[0], 4500 * MS, HS_BUTTON_CENTER);
  press(&w[0], 5000 * MS, HS_BUTTON_CENTER);
  press(&w[1], 4550 * MS, HS_BUTTON_CENTER);
  press(&w[1], 5050 * MS, HS_BUTTON_CENTER);
  for (uint64_t t = FRAME_NS; t <= 12000 * MS; t += FRAME_NS)
    for (int i = 0; i < 2; i++) frame(&w[i], t);
  bool played = recorded(w[0].machine, ids[1]) && recorded(w[1].machine, ids[0]);
  printf("peer play: %s, %zu bytes, %zu audio samples, %zu saves, contrast %u\n",
         played ? "each walker recorded the other" : "FAILED",
         w[0].bytes_sent + w[1].bytes_sent, w[0].samples, w[0].saves,
         hs_display_contrast(w[0].machine));
  w[0].peer = w[1].peer = NULL;
  close_frontend(&w[1]);

  /* Save, load, and run the loaded walker beside the original. */
  Frontend *a = &w[0];
  HsBytes state;
  HsRunResult r;
  uint64_t now = hs_now_ns(a->machine);
  check(hs_run_to_save_state(a->machine, now + 1000 * MS, a->inputs, a->count, on_event, a,
                             0, NULL, &r, &state), "save");
  consumed(a, r.inputs_consumed);
  HsSaveStateInfo info;
  check(hs_save_state_inspect(state.data, state.len, &info), "inspect");
  Frontend b;
  HsMachine *loaded;
  check(hs_machine_load(state.data, state.len, NULL, 0, &loaded), "load");
  open_frontend(&b, loaded);
  uint64_t a0 = hs_now_ns(a->machine), b0 = hs_now_ns(b.machine);
  press(a, a0 + 500 * MS, HS_BUTTON_RIGHT);
  press(&b, b0 + 500 * MS, HS_BUTTON_RIGHT);
  for (uint64_t t = FRAME_NS; t <= 3000 * MS; t += FRAME_NS) {
    frame(a, a0 + t);
    frame(&b, b0 + t);
  }
  bool continued = same_walker(a->machine, b.machine);
  printf("save state: %zu bytes, flash %s, captured %.3f ms after the request; "
         "loaded walker %s the original\n",
         state.len, info.flash ? "included" : "omitted", (r.now_ns - now) / 1e6,
         continued ? "matches" : "DIFFERS FROM");
  hs_bytes_free(state);
  close_frontend(&b);

  /* Rest, then catch up three days of a phone's counts. */
  uint64_t start = hs_now_ns(a->machine);
  while (hs_at_rest(a->machine) == HS_BUSY && hs_now_ns(a->machine) < start + 400000 * MS)
    frame(a, hs_now_ns(a->machine) + 100 * MS);
  check(hs_at_rest(a->machine), "rest");
  HsWalk before, after, again;
  check(hs_walk(a->machine, &before), "walk");
  uint32_t hour = before.clock / 3600;
  HsHourSteps steps[] = {{hour + 1, 1200}, {hour + 30, 4321}, {hour + 71, 77}};
  uint32_t target = (hour + 72) * 3600 + 15;
  HsCatchUp result, none;
  check(hs_catch_up(a->machine, target, steps, 3, &result), "catch up");
  check(hs_walk(a->machine, &after), "walk");
  check(hs_catch_up(a->machine, target, NULL, 0, &none), "catch up again");
  check(hs_walk(a->machine, &again), "walk");
  HsBytes checkpoint;
  check(hs_checkpoint(a->machine, &checkpoint), "checkpoint");
  HsMachine *restored;
  check(hs_machine_restore(checkpoint.data, checkpoint.len, &restored), "restore");
  HsWalk restored_walk;
  check(hs_walk(restored, &restored_walk), "walk");
  hs_bytes_free(checkpoint);
  hs_machine_free(restored);
  printf("caught up %u hours, %u days, %u steps: %u total, %u watts, history %u %u %u\n",
         result.hours, result.days, result.steps, after.total_steps, after.watts,
         after.history[0], after.history[1], after.history[2]);
  bool caught_up = result.steps == 5598 && none.steps == 0 && same_walk(&after, &again) &&
                   same_walk(&after, &restored_walk);
  close_frontend(a);
  free(firmware);
  free(source);
  return played && continued && caught_up ? 0 : 1;
}
