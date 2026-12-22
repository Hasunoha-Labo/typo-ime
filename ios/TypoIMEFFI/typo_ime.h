// The decoder in rust/typo-ime-c, which `just ios-rust` builds as a static library for each SDK.
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

typedef struct TypoDecoder TypoDecoder;

typedef struct {
    // A Unicode scalar: one letter key of the Japanese layout.
    uint32_t key;
    // The tap point in layout units; NaN for a press with no point, read as the key's center.
    double x;
    double y;
} TypoTap;

// Opens the dictionary file at `path`, a TYPOLEX1 file; NULL if it cannot be read.
TypoDecoder *typo_decoder_open(const char *path);

#ifdef __APPLE__
#include <TargetConditionals.h>
#if TARGET_OS_OSX
bool typo_decoder_use_independent_searches(const TypoDecoder *decoder);
#endif
#endif

void typo_decoder_free(TypoDecoder *decoder);

// Decodes `count` taps into a JSON object: preedit, pending, baseline, candidates (surface,
// reading, romaji, cost, channel, corrected, english, learn, last_word) and auto_apply, plus commit, the
// text a commit of the same keys inserts, commit_learn and commit_last_word, when `commit` is
// set. text_gap goes to typo_decoder_learn_text. With `final` false, front holds the conversions
// of the front of the taps (surface, reading, corrected, keys, the number of taps it converts,
// picked, learn and last_word), empty unless the first candidate is three bunsetsu or more, or,
// when it keeps the taps as typed and a correction costs less, that correction is.
// NULL when the decode fails. Safe to call from any thread; free the result with
// typo_string_free.
char *typo_decoder_decode(const TypoDecoder *decoder, const TypoTap *taps, size_t count,
                          bool final, bool commit, size_t limit);

// As typo_decoder_decode, for taps typed right after the word with `reading` and `surface` was
// committed: a last_word of the candidate committed. The first word converts as it would after
// that word, not at the start of a sentence. With either NULL, the same as typo_decoder_decode.
// `rest` tells the taps are what is left of a composition a front part was committed from: front
// then also comes from a first candidate of one or two bunsetsu, so the rest can be put right
// part by part to its end. A fresh input passes false.
char *typo_decoder_decode_after(const TypoDecoder *decoder, const char *reading,
                                const char *surface, bool rest, const TypoTap *taps,
                                size_t count, bool final, bool commit, size_t limit);

// Maps the immutable Mozc emoticon TSV for the open list. Without it, the list still offers
// its ordinary conversions. Returns false if the file cannot be read.
bool typo_decoder_open_kaomoji(const TypoDecoder *decoder, const char *path);

// The candidates the open candidate list adds after those of typo_decoder_decode_after with the
// same arguments and rest unset, which shapes only front parts: the other spellings of the readings its candidates show, every one for a reading
// typed as it is or the first candidate's and at most `more` of the rest, as a JSON
// object whose candidates are as that decode's. Each learn weighs a pick against every candidate
// before it. Matching kaomoji go after these candidates, with kaomoji=true, no learn or
// last_word and an empty pending. NULL when the decode fails; free the result with typo_string_free.
char *typo_decoder_more(const TypoDecoder *decoder, const char *reading, const char *surface,
                        const TypoTap *taps, size_t count, bool final, size_t limit, size_t more);

// Opens the English word list at `words` and the letter n-gram at `letters`, with which the
// decoder offers keys spelled in Latin letters, a candidate whose `english` is set: it spells
// every key, pending ones too. False if either cannot be read; the decoder then offers none.
bool typo_decoder_open_english(const TypoDecoder *decoder, const char *words, const char *letters);

// Opens what the decoder learned before, kept in the directory `dir`, which is made if missing.
// Until then the decoder learns in memory only. False when learning is off, after an update of
// the files stopped halfway and could not be finished.
bool typo_decoder_open_memory(const TypoDecoder *decoder, const char *dir);
TypoDecoder *typo_decoder_prepare_reset(TypoDecoder *decoder, const char *dir, const char *request);
bool typo_decoder_reset_notice(const TypoDecoder *decoder, bool shown);

// Maps the character n-gram at `path`, a TYPONGR1 file, with which the decoder puts first the
// conversion of the first reading the n-gram prefers. False if it cannot be read; decodes then go
// on without it.
bool typo_decoder_open_ngram(const TypoDecoder *decoder, const char *path);

// Turns the rerank by the character n-gram on or off for this decoder, keeping what it has
// learned and its English tables. Without a table from typo_decoder_open_ngram it changes
// nothing. False only when there is no decoder.
bool typo_decoder_set_rerank(const TypoDecoder *decoder, bool on);

// Opt-in live-conversion rules. Bits 0, 1, 2 enable reading-extension protection,
// drawn-out ending protection and the original display-only hiragana literal, respectively.
// Bit 3 selects the drawn-out-only display rule and takes precedence over bit 2.
// Bit 4 enables adjacent transpositions across romaji units.
bool typo_decoder_set_typed_first(TypoDecoder *decoder, uint8_t steps);

// Learns the candidate whose `learn` (or `commit_learn`) a decode gave: one the user chose, with
// `picked`, ranks first next time; one committed as first only strengthens what earlier picks
// taught. False when nothing changed.
bool typo_decoder_learn(const TypoDecoder *decoder, const char *token, bool picked);

// Learns a sentence committed a part at a time as one candidate of `count` taps typed after the
// word with `reading` and `surface` (either NULL for none), so it comes first the next time those
// taps are typed. `tokens` is a JSON array of the `learn` of each front part in turn and then of
// the candidate the taps after them were committed as. A sentence the decoder already put first
// only strengthens what earlier picks taught. A front part's `learn` also goes to
// typo_decoder_learn alone. False when nothing changed.
bool typo_decoder_learn_sentence(const TypoDecoder *decoder, const char *reading, const char *surface,
                                 const TypoTap *taps, size_t count, const char *tokens);

// Learns `surface` for `reading`, a conversion the decoder did not offer, such as katakana, with
// the text_gap of the decode the user chose it from.
bool typo_decoder_learn_text(const TypoDecoder *decoder, const char *reading, const char *surface,
                             int64_t gap);

// Writes what was learned since the last save to the directory; the keyboard calls it when it
// closes. False when it could not.
bool typo_decoder_save(const TypoDecoder *decoder);

void typo_string_free(char *string);

typedef struct {
    // phys_footprint, which iOS holds an extension's memory limit against.
    uint64_t phys_footprint;
    // The highest phys_footprint since the process started.
    uint64_t peak;
    // How far phys_footprint is from the limit; 0 where the kernel sets none.
    uint64_t limit_remaining;
} TypoMemory;

// The process's memory in bytes; all 0 where the platform gives none.
TypoMemory typo_memory(void);
