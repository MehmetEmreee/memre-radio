#include <uhd.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
    uhd_usrp_handle usrp;
    uhd_rx_streamer_handle stream;
    uhd_rx_metadata_handle metadata;
    bool running;
    bool gain_set;
    bool agc;
    double gain;
    size_t channels;
    size_t channel_list[2];
    size_t stream_channels;
    size_t single_channel;
    char single_antenna[16];
    double rate;
    double clock;
    double freq;
    double lo_offset;
    double bandwidth;
    double discard_before;
    int64_t next_sample;
    bool have_next_sample;
    uint64_t overflows;
    uint64_t lost_samples;
} receiver;

// UHD repeats the AD9361 RF DC offset calibration (100-200 ms) whenever the LO moves more
// than 100 MHz from the point of the last one. FM and Band III are 127 MHz apart but both
// lie within 100 MHz of this frequency, so calibrating here covers every live station.
static const double CAL_FREQ = 160e6;
static const double CAL_WINDOW = 100e6;

static int tune_to_cal_freq(receiver *r) {
    uhd_tune_request_t tune = {
        .target_freq = CAL_FREQ,
        .rf_freq_policy = UHD_TUNE_REQUEST_POLICY_AUTO,
        .dsp_freq_policy = UHD_TUNE_REQUEST_POLICY_AUTO,
        .args = "",
    };
    uhd_tune_result_t result;
    return uhd_usrp_set_rx_freq(r->usrp, &tune, r->channel_list[0], &result);
}

// Drops samples that are already queued and gives the front end time to settle.
static int discard_queued(receiver *r) {
    int64_t whole;
    double fraction;
    if (uhd_usrp_get_time_now(r->usrp, 0, &whole, &fraction)) return 1;
    r->discard_before = whole + fraction + .010;
    r->have_next_sample = false;
    return 0;
}

static int command(receiver *r, uhd_stream_mode_t mode) {
    uhd_stream_cmd_t cmd = {.stream_mode = mode, .stream_now = true};
    if (mode == UHD_STREAM_MODE_START_CONTINUOUS && r->stream_channels == 2) {
        if (uhd_usrp_get_time_now(r->usrp, 0, &cmd.time_spec_full_secs, &cmd.time_spec_frac_secs)) return 1;
        cmd.stream_now = false;
        cmd.time_spec_frac_secs += .100;
        if (cmd.time_spec_frac_secs >= 1.0) {
            ++cmd.time_spec_full_secs;
            cmd.time_spec_frac_secs -= 1.0;
        }
    }
    return uhd_rx_streamer_issue_stream_cmd(r->stream, &cmd);
}

void memre_close(receiver *r) {
    if (r->running) command(r, UHD_STREAM_MODE_STOP_CONTINUOUS);
    if (r->metadata) uhd_rx_metadata_free(&r->metadata);
    if (r->stream) uhd_rx_streamer_free(&r->stream);
    if (r->usrp) uhd_usrp_free(&r->usrp);
    free(r);
}

receiver *memre_open(char *name, char *serial, char *error, size_t cap) {
    receiver *r = calloc(1, sizeof(*r));
    if (!r) return NULL;
    // Start directly at 32.768 MHz so 2.048 MSPS (16:1) and 8.192 MSPS (4:1)
    // both use even decimation with halfband filters and zero clock switches.
    r->clock = 32.768e6;
    r->channel_list[0] = 0;
    r->channel_list[1] = 1;
    r->stream_channels = 1;
    r->single_channel = 0;
    snprintf(r->single_antenna, sizeof(r->single_antenna), "RX2");
    r->lo_offset = NAN;
    if (uhd_usrp_make(&r->usrp, "type=b200,master_clock_rate=32.768e6,num_recv_frames=512")
        || uhd_rx_metadata_make(&r->metadata)
        || uhd_usrp_get_rx_num_channels(r->usrp, &r->channels)
        || tune_to_cal_freq(r)) {
        uhd_get_last_error(error, cap);
        memre_close(r);
        return NULL;
    }
    uhd_usrp_rx_info_t info;
    if (!uhd_usrp_get_rx_info(r->usrp, 0, &info)) {
        snprintf(name, cap, "%s", info.mboard_name);
        snprintf(serial, cap, "%s", info.mboard_serial);
        uhd_usrp_rx_info_free(&info);
    }
    return r;
}

size_t memre_channels(receiver *r) {
    return r->channels;
}

int memre_gain(receiver *r, double gain, bool agc) {
    for (size_t i = 0; i < r->stream_channels; ++i) {
        size_t ch = r->channel_list[i];
        if ((!r->gain_set || r->agc != agc) && uhd_usrp_set_rx_agc(r->usrp, agc, ch)) {
            r->gain_set = false;
            return 1;
        }
        // Always apply manual gain immediately so live UI slider changes take effect without restart.
        if (!agc && uhd_usrp_set_rx_gain(r->usrp, gain, ch, "")) {
            r->gain_set = false;
            return 1;
        }
    }
    r->agc = agc;
    r->gain = gain;
    r->gain_set = true;
    return 0;
}

int memre_get_gain(receiver *r, double *actual) {
    return uhd_usrp_get_rx_gain(r->usrp, r->channel_list[0], "", actual);
}

int memre_idle(receiver *r) {
    if (!r->running) return 0;
    int error = command(r, UHD_STREAM_MODE_STOP_CONTINUOUS);
    if (!error) {
        r->running = false;
        r->have_next_sample = false;
    }
    return error;
}

int memre_set_input(receiver *r, size_t channel, const char *antenna) {
    if (channel >= r->channels) return 1;
    if (!antenna || !antenna[0]) antenna = "RX2";
    if (r->single_channel == channel && strcmp(r->single_antenna, antenna) == 0
        && r->stream_channels == 1) {
        return 0;
    }
    if (r->single_channel == channel && r->stream_channels == 1 && r->rate > 0) {
        // Only the antenna switch of the streaming channel changes.
        if (uhd_usrp_set_rx_antenna(r->usrp, antenna, channel)) return 1;
        snprintf(r->single_antenna, sizeof(r->single_antenna), "%s", antenna);
        return discard_queued(r);
    }
    if (memre_idle(r)) return 1;
    if (r->stream) {
        uhd_rx_streamer_free(&r->stream);
        r->stream = NULL;
    }
    r->single_channel = channel;
    snprintf(r->single_antenna, sizeof(r->single_antenna), "%s", antenna);
    r->stream_channels = 1;
    r->channel_list[0] = channel;
    r->rate = 0;
    r->freq = 0;
    r->lo_offset = NAN;
    r->bandwidth = 0;
    return 0;
}

int memre_set_dual(receiver *r, bool dual) {
    size_t count = dual ? 2 : 1;
    if (count == 2 && r->channels < 2) return 1;
    if (r->stream_channels == count) return 0;
    if (memre_idle(r)) return 1;
    if (r->stream) {
        // Drain any stale USB packets queued on the previous single/dual streamer before recreating.
        float drain[2][1024];
        void *ptrs[2] = {drain[0], drain[1]};
        size_t got = 0;
        for (int i = 0; i < 8; ++i) {
            if (uhd_rx_streamer_recv(r->stream, ptrs, 512, &r->metadata, .01, false, &got) || got == 0) break;
        }
        uhd_rx_streamer_free(&r->stream);
    }
    r->stream = NULL;
    r->rate = 0;
    r->freq = 0;
    r->lo_offset = NAN;
    r->bandwidth = 0;
    r->stream_channels = count;
    if (count == 2) {
        r->channel_list[0] = 0;
        r->channel_list[1] = 1;
    } else {
        r->channel_list[0] = r->single_channel;
    }
    return 0;
}

static double select_clock(double rate, size_t stream_channels) {
    // B210 limits dual-RX to <= 30.72 MHz, so dual-RX 2.048 MSPS uses 16.384 MHz (8:1 even).
    // Single-RX narrowband FM/DAB+ (2.048 MSPS, 16:1) and 8.192 MSPS scan (4:1) share 32.768 MHz
    // (even decimation, halfband active, zero CIC rolloff).
    // Wideband 25.6 MSPS single-capture FM / Band III sweep uses 25.6 MHz MCR (1:1 bypass,
    // flat passband with no FPGA halfband droop).
    if (stream_channels == 2) {
        return rate == 2048000.0 ? 16.384e6 : 30.72e6;
    }
    if (rate == 25600000.0) {
        return 25.6e6;
    }
    if (rate == 2048000.0 || rate == 4096000.0 || rate == 8192000.0) {
        return 32.768e6;
    }
    return 30.72e6;
}

int memre_configure(receiver *r, double hz, double rate, double lo_offset, double *actual) {
    // DAB+ (2.048 MSPS, lo_offset=0, 1.536 MHz occupied BW) benefits from a tighter 2.2 MHz
    // analog baseband filter to reject out-of-band blockers; FM (+300 kHz LO) uses 2.56 MHz,
    // and wideband 25.6 MSPS uses 32.0 MHz (clamped at AD9361's 56 MHz max).
    double want_bw = (rate == 2048000.0 && lo_offset == 0.0) ? 2.2e6 : fmin(rate * 1.25, 56.0e6);
    if (r->rate != rate) {
        if (memre_idle(r)) return 1;
        if (r->stream) uhd_rx_streamer_free(&r->stream);
        r->stream = NULL;
        r->rate = 0;
        r->freq = 0;
        r->lo_offset = NAN;
        r->bandwidth = 0;
        double clock = select_clock(rate, r->stream_channels);
        if (r->clock != clock) {
            // Reset DDC decimation to 1:1 on all RX channels before switching MCR so UHD never
            // computes a transient odd decimation (e.g. 25.6 MHz / 2.048 MHz = 13) mid-transition.
            for (size_t ch = 0; ch < r->channels; ++ch) {
                uhd_usrp_set_rx_rate(r->usrp, r->clock, ch);
            }
            // A new clock always calibrates at the current LO.
            if (tune_to_cal_freq(r)) return 1;
            if (uhd_usrp_set_master_clock_rate(r->usrp, clock, 0)) return 1;
            r->clock = clock;
        }
        for (size_t i = 0; i < r->stream_channels; ++i) {
            size_t ch = r->channel_list[i];
            const char *antenna = r->stream_channels == 1
                ? r->single_antenna
                : (ch == 0 ? "RX2" : "TX/RX");
            if (uhd_usrp_set_rx_rate(r->usrp, rate, ch)
                || uhd_usrp_set_rx_antenna(r->usrp, antenna, ch)
                || uhd_usrp_set_rx_bandwidth(r->usrp, want_bw, ch)) {
                return 1;
            }
        }
        r->rate = rate;
        r->bandwidth = want_bw;
        if (r->gain_set) {
            bool agc = r->agc;
            double gain = r->gain;
            r->gain_set = false;
            if (memre_gain(r, gain, agc)) return 1;
        }
    } else if (r->bandwidth != want_bw) {
        for (size_t i = 0; i < r->stream_channels; ++i) {
            if (uhd_usrp_set_rx_bandwidth(r->usrp, want_bw, r->channel_list[i])) return 1;
        }
        r->bandwidth = want_bw;
    }
    if (uhd_usrp_get_rx_rate(r->usrp, r->channel_list[0], actual)) return 1;
    uhd_stream_args_t args = {
        .cpu_format = "fc32", .otw_format = "sc16", .args = "",
        .channel_list = r->channel_list, .n_channels = (int)r->stream_channels
    };
    uhd_tune_request_t tune = {0};
    tune.target_freq = hz;
    if (lo_offset != 0.0) {
        tune.rf_freq_policy = UHD_TUNE_REQUEST_POLICY_MANUAL;
        tune.rf_freq = hz + lo_offset;
        tune.dsp_freq_policy = UHD_TUNE_REQUEST_POLICY_AUTO;
    } else {
        tune.rf_freq_policy = UHD_TUNE_REQUEST_POLICY_AUTO;
        tune.dsp_freq_policy = UHD_TUNE_REQUEST_POLICY_AUTO;
    }
    tune.args = "";
    uhd_tune_result_t result;
    if (r->freq != hz || isnan(r->lo_offset) || r->lo_offset != lo_offset) {
        // Calibration and wide captures overrun the USB queue. A plain retune does not.
        bool restart_stream = r->running && r->freq > 0.0
            && (fabs(hz - CAL_FREQ) > CAL_WINDOW || (r->rate >= 10e6 && fabs(r->freq - hz) > 5e6));
        if (restart_stream) {
            if (memre_idle(r)) return 1;
            if (r->stream) {
                float drain[2][1024];
                void *ptrs[2] = {drain[0], drain[1]};
                size_t got = 0;
                for (int i = 0; i < 16; ++i) {
                    if (uhd_rx_streamer_recv(r->stream, ptrs, 512, &r->metadata, .005, false, &got) || got == 0) break;
                }
            }
        }
        for (size_t i = 0; i < r->stream_channels; ++i) {
            if (uhd_usrp_set_rx_freq(r->usrp, &tune, r->channel_list[i], &result)) return 1;
        }
        if (discard_queued(r)) return 1;
        r->freq = hz;
        r->lo_offset = lo_offset;
    }
    if (!r->stream) {
        if (uhd_rx_streamer_make(&r->stream)) return 1;
        if (uhd_usrp_get_rx_stream(r->usrp, &args, r->stream)) {
            uhd_rx_streamer_free(&r->stream);
            r->stream = NULL;
            return 1;
        }
    }
    if (!r->running) {
        if (command(r, UHD_STREAM_MODE_START_CONTINUOUS)) return 1;
        r->running = true;
        r->have_next_sample = false;
    }
    return 0;
}

void memre_rx_stats(receiver *r, uint64_t *overflows, uint64_t *lost_samples) {
    *overflows = r->overflows;
    *lost_samples = r->lost_samples;
}

int memre_recv(receiver *r, float *samples, float *second, size_t len, size_t *read) {
    void *buffers[] = {samples, second};
    uhd_rx_metadata_error_code_t code;
    if (!r->running || uhd_rx_streamer_recv(r->stream, buffers, len, &r->metadata, .15, false, read) ||
        uhd_rx_metadata_error_code(r->metadata, &code)) return 1;
    if (code == UHD_RX_METADATA_ERROR_CODE_OVERFLOW) ++r->overflows;
    if (code == UHD_RX_METADATA_ERROR_CODE_ALIGNMENT || code == UHD_RX_METADATA_ERROR_CODE_LATE_COMMAND) {
        // Transient dual-RX timestamp alignment error right after stream start/clock change:
        // restart the timed dual stream cleanly instead of aborting the USRP session.
        if (r->stream_channels == 2) {
            command(r, UHD_STREAM_MODE_STOP_CONTINUOUS);
            command(r, UHD_STREAM_MODE_START_CONTINUOUS);
        }
        *read = 0;
        return 0;
    }
    if (code != UHD_RX_METADATA_ERROR_CODE_NONE && code != UHD_RX_METADATA_ERROR_CODE_TIMEOUT
        && code != UHD_RX_METADATA_ERROR_CODE_OVERFLOW) return 1;
    // UHD can return valid samples that precede the overflow in the same call.
    if (*read) {
        int64_t whole;
        double fraction;
        if (uhd_rx_metadata_time_spec(r->metadata, &whole, &fraction)) return 1;
        if (whole + fraction < r->discard_before) {
            *read = 0;
        } else {
            r->discard_before = 0;
            int64_t first = llround(whole * r->rate + fraction * r->rate);
            if (r->have_next_sample && first > r->next_sample) {
                r->lost_samples += (uint64_t)(first - r->next_sample);
            }
            r->next_sample = first + (int64_t)*read;
            r->have_next_sample = true;
        }
    }
    return code == UHD_RX_METADATA_ERROR_CODE_OVERFLOW ? 2 : 0;
}
