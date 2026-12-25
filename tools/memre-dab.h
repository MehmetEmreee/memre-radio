// SPDX-License-Identifier: GPL-2.0-or-later
// Stdio mode for the welle-cli DAB receiver. No tuner, network or audio device.
#include <algorithm>
#include <array>
#include <atomic>
#include <chrono>
#include <condition_variable>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <map>
#include <memory>
#include <mutex>
#include <thread>
#include <unordered_map>
#include <utility>
#include "input/null_device.h"
#include "backend/memre-qos.h"

namespace memre {
class Frames {
    std::mutex lock;
public:
    void send(uint8_t type, const void* data, uint32_t size, const uint32_t* service = nullptr) {
        const uint32_t wireSize = size + (service ? sizeof(*service) : 0);
        const uint8_t header[] = { type, uint8_t(wireSize), uint8_t(wireSize >> 8),
            uint8_t(wireSize >> 16), uint8_t(wireSize >> 24) };
        std::lock_guard<std::mutex> guard(lock);
        if (std::fwrite(header, 1, sizeof header, stdout) != sizeof header ||
            (service && std::fwrite(service, sizeof(*service), 1, stdout) != 1) ||
            (size && std::fwrite(data, 1, size, stdout) != size) ||
            std::fflush(stdout) != 0) {
            std::_Exit(1);
        }
    }
};

class PipeInput final : public CNullDevice {
    std::array<DSPCOMPLEX, 4096> buffer;
    size_t index = 0;
    size_t length = 0;
    uint32_t remaining = 0;
    const bool framed;
    std::mutex& wakeMutex;
    std::condition_variable& wakeCv;
    std::atomic<bool>& resumed;
    bool discontinuity = false;

    void refill() {
        if (framed) {
            while (!remaining) {
                if (std::fread(&remaining, sizeof(remaining), 1, stdin) != 1) std::_Exit(0);
                if (!remaining) {
                    uint32_t id;
                    if (std::fread(&id, sizeof(id), 1, stdin) != 1) std::_Exit(1);
                    if (id == RESUME) {
                        discontinuity = true;
                        resumed.store(true);
                        continue;
                    }
                    {
                        std::lock_guard<std::mutex> guard(wakeMutex);
                        serviceId.store(id);
                    }
                    wakeCv.notify_one();
                }
            }
        }
        const size_t want = framed ? std::min<size_t>(remaining, buffer.size()) : buffer.size();
        length = std::fread(buffer.data(), sizeof(DSPCOMPLEX), want, stdin);
        if (!length) std::_Exit(std::ferror(stdin) ? 1 : 0);
        if (framed) remaining -= length;
    }
public:
    // Sent instead of a service ID when IQ continues after the tuner was used
    // elsewhere. The ensemble and all attached services stay configured.
    static constexpr uint32_t RESUME = 0xffffffff;
    PipeInput(bool framed, uint32_t id, std::mutex& wakeMutex, std::condition_variable& wakeCv,
              std::atomic<bool>& resumed)
        : framed(framed), wakeMutex(wakeMutex), wakeCv(wakeCv), resumed(resumed), serviceId(id) {}
    std::atomic<uint32_t> serviceId;
    std::atomic<uint64_t> samplesRead{0};

    bool is_ok() override { return true; }
    bool restart() override { return true; }
    // OFDM requests at most one symbol at a time. This input blocks until
    // that many samples arrive, so the receiver need not poll a ring buffer.
    int32_t getSamplesToRead() override { return 4096; }
    bool takeDiscontinuity() override { return std::exchange(discontinuity, false); }
    int32_t getSamples(DSPCOMPLEX* out, int32_t size) override {
        int32_t copied = 0;
        while (copied < size) {
            if (index == length) {
                index = 0;
                refill();
                samplesRead.fetch_add(length, std::memory_order_relaxed);
            }
            const size_t count = std::min(length - index, size_t(size - copied));
            std::memcpy(out + copied, buffer.data() + index, count * sizeof(DSPCOMPLEX));
            index += count;
            copied += count;
        }
        return copied;
    }
};

class Controller final : public RadioInterface {
    Frames& frames;
    std::mutex appTypeMutex;
    std::unordered_map<uint32_t, int> motAppTypes;

    void parseFig0Ext13(const uint8_t* data, size_t len) {
        if (len < 2) return;
        const bool pd = (data[0] & 0x20) != 0;
        size_t pos = 1;
        const size_t sidBytes = pd ? 4 : 2;
        while (pos + sidBytes + 1 <= len) {
            uint32_t sid = 0;
            for (size_t b = 0; b < sidBytes; ++b) sid = (sid << 8) | data[pos + b];
            pos += sidBytes;
            const uint8_t noApps = data[pos] & 0x0F;
            pos += 1;
            for (uint8_t a = 0; a < noApps && pos + 2 <= len; ++a) {
                const uint16_t uaType = (uint16_t(data[pos]) << 3) | (data[pos + 1] >> 5);
                const size_t uaLen = data[pos + 1] & 0x1F;
                pos += 2;
                if (pos + uaLen > len) return;
                // ETSI TS 101 499 / EN 300 401 §8.1.20: MOT SlideShow X-PAD AppTy.
                if (!pd && uaType == 0x0002 && uaLen >= 2) {
                    const int xpadAppTy = data[pos] & 0x1F;
                    if (xpadAppTy >= 2 && xpadAppTy <= 30) {
                        std::lock_guard<std::mutex> guard(appTypeMutex);
                        motAppTypes[sid] = xpadAppTy;
                    }
                }
                pos += uaLen;
            }
        }
    }
public:
    explicit Controller(Frames& frames) : frames(frames) {}
    std::atomic<bool> locked{false};
    std::atomic<bool> resumed{false};
    std::atomic<float> snr{0};
    std::atomic<unsigned> validFibs{0}, badFibs{0}, syncLosses{0};
    std::atomic<int> afcHz{0};

    int motAppTypeFor(uint32_t sid) {
        std::lock_guard<std::mutex> guard(appTypeMutex);
        auto it = motAppTypes.find(sid);
        return it == motAppTypes.end() ? 12 : it->second;
    }

    void onSNR(float value) override { snr = value; }
    void onSyncChange(char sync) override {
        // Old audio has been discarded at this point: PCM after 'R' is new.
        if (!sync && resumed.exchange(false)) {
            locked = false;
            frames.send('R', nullptr, 0);
        }
        if (locked.exchange(sync != 0) && !sync) ++syncLosses;
    }
    void onFrequencyCorrectorChange(int fine, int coarse) override { afcHz = fine + coarse; }
    void onServiceDetected(uint32_t) override {}
    void onNewEnsemble(uint16_t) override {}
    void onSetEnsembleLabel(DabLabel&) override {}
    void onDateTimeUpdate(const dab_date_time_t&) override {}
    void onTIIMeasurement(tii_measurement_t&&) override {}
    void onFIBDecodeSuccess(bool ok, const uint8_t* fib) override {
        if (!ok) {
            ++badFibs;
            return;
        }
        ++validFibs;
        // welle gives us 256 unpacked bits. Forward CRC-checked FIG 0/6, 0/13
        // (user applications / MOT / SPI signalling) and 0/21 records.
        std::array<uint8_t, 30> packed{};
        for (size_t i = 0; i < packed.size(); ++i) {
            for (size_t bit = 0; bit < 8; ++bit) {
                packed[i] = (packed[i] << 1) | (fib[i * 8 + bit] & 1);
            }
        }
        for (size_t i = 0; i + 1 < packed.size();) {
            const uint8_t header = packed[i];
            const size_t length = header & 31;
            if (header == 0xff || length == 0 || i + length >= packed.size()) break;
            const uint8_t extension = packed[i + 1] & 31;
            if ((header >> 5) == 0 && (extension == 6 || extension == 13 || extension == 21)) {
                if (extension == 13) {
                    parseFig0Ext13(packed.data() + i + 1, length);
                }
                frames.send('F', packed.data() + i, length + 1);
            }
            i += length + 1;
        }
    }
    void onInputFailure() override { std::_Exit(1); }
};

class Programme final : public ProgrammeHandlerInterface {
    Frames& frames;
    std::array<int16_t, 2> tail{};
    std::atomic<bool> discontinuity{false};
    int lastProgressTid = -1;
    int lastProgressSeg = -1;
    const bool stats;
public:
    const uint32_t id;
    const bool framed;
    std::atomic<bool> audioEnabled;
    Programme(Frames& frames, uint32_t id, bool framed, bool audioEnabled, bool stats)
        : frames(frames), stats(stats), id(id), framed(framed), audioEnabled(audioEnabled) {}
    std::atomic<unsigned> auCrcErrors{0}, rsAttempts{0}, rsFailed{0}, aacAttempts{0}, aacFailed{0};
    std::atomic<uint64_t> pcmMicros{0};

    void setAudioEnabled(bool enabled) {
        if (enabled && !audioEnabled.load(std::memory_order_relaxed)) {
            discontinuity.store(false, std::memory_order_relaxed);
            tail = {0, 0};
        }
        audioEnabled.store(enabled, std::memory_order_relaxed);
    }

    void onFrameErrors(int errors) override {
        if (audioEnabled.load(std::memory_order_relaxed)) auCrcErrors += errors;
    }
    void onRsErrors(bool uncorrected, int) override {
        if (!audioEnabled.load(std::memory_order_relaxed)) return;
        ++rsAttempts;
        if (uncorrected) ++rsFailed;
    }
    void onAacErrors(int error) override {
        if (!audioEnabled.load(std::memory_order_relaxed)) return;
        ++aacAttempts;
        if (error) ++aacFailed;
    }
    void onAudioDiscontinuity() override {
        if (audioEnabled.load(std::memory_order_relaxed))
            discontinuity.store(true, std::memory_order_relaxed);
    }
    void onPADLengthError(size_t, size_t) override {}
    void onNewAudio(std::vector<int16_t>&& audio, int rate, const std::string& mode) override {
        if (!audioEnabled.load(std::memory_order_relaxed)) return;
        // FAAD can yield no samples while priming. It is not an audio frame.
        if (audio.empty() || audio.size() % 2 != 0) return;
        if (rate > 0) pcmMicros += audio.size() * 500000ULL / rate;
        // Blend the boundary when an AU was rejected but PCM remains queued.
        if (discontinuity.exchange(false, std::memory_order_relaxed) && rate > 0) {
            const int ramp = std::min<int>(audio.size() / 2, rate / 200);
            for (int i = 0; i < ramp; ++i) {
                for (int ch = 0; ch < 2; ++ch) {
                    auto& sample = audio[2 * i + ch];
                    sample = (tail[ch] * (ramp - i) + sample * i) / ramp;
                }
            }
        }
        std::copy(audio.end() - 2, audio.end(), tail.begin());
        // Native-endian PCM16 on the local machine. Decoder supplies two channels.
        const int16_t flag = mode.find("Stereo") != std::string::npos;
        audio.insert(audio.begin(), {int16_t(rate / 100), flag});
        frames.send('A', audio.data(), audio.size() * sizeof(int16_t), framed ? &id : nullptr);
    }
    void onNewDynamicLabel(const std::string& label) override {
        frames.send('D', label.data(), label.size(), framed ? &id : nullptr);
    }
    void onMOTProgress(int transportId, int segNumber, bool lastSeg, bool isHeader, size_t bodyReceived, size_t bodySize) override {
        const bool firstForTid = (transportId != lastProgressTid);
        const bool milestone = firstForTid || lastSeg || isHeader ||
            (segNumber >= 0 && (segNumber - lastProgressSeg >= 8 || segNumber == 0));
        if (!milestone) return;
        lastProgressTid = transportId;
        lastProgressSeg = segNumber;
        const auto payload = nlohmann::json{
            {"tid", transportId},
            {"seg", segNumber},
            {"last", lastSeg},
            {"hdr", isHeader},
            {"rx", bodyReceived},
            {"total", bodySize}
        }.dump();
        frames.send('P', payload.data(), payload.size(), framed ? &id : nullptr);
    }
    void onMOT(const mot_file_t& slide) override {
        if (!slide.data.empty() && slide.data.size() <= 5 * 1024 * 1024) {
            if (stats) {
                std::fprintf(stderr, "DAB_MOT sid=%04X bytes=%zu subtype=%d name=%s\n",
                    id, slide.data.size(), slide.content_sub_type, slide.content_name.c_str());
            }
            frames.send('M', slide.data.data(), slide.data.size(), framed ? &id : nullptr);
        }
    }
};

inline int run(int argc, char** argv) {
    if (argc == 2 && std::string(argv[1]) == "--memre-probe") {
        std::puts("memre-dab-v4");
        return 0;
    }
    const uint32_t initialId = argc > 2 ? std::stoul(argv[2], nullptr, 16) : 0;
    const bool framed = argc > 3 && std::string(argv[3]) == "--framed";
    const char* bgEnv = std::getenv("MEMRE_DAB_BG_MOT");
    const bool bgMotEnabled = framed && (!bgEnv || std::string(bgEnv) != "0");
    constexpr size_t MAX_SERVICES = 16;

    memre_live_thread();
    std::mutex wakeMutex;
    std::condition_variable wakeCv;
    Frames frames;
    Controller controller(frames);
    // Destroyed AFTER receiver so DabAudio threads always join first.
    std::map<uint32_t, std::unique_ptr<Programme>> programmes;
    std::map<uint32_t, int> appliedMotAppTypes;
    PipeInput input(framed, initialId, wakeMutex, wakeCv, controller.resumed);
    RadioReceiver receiver(controller, input, RadioReceiverOptions{});
    receiver.expectService(initialId);
    receiver.restart(false);

    uint32_t selected = 0;
    auto selectedAt = std::chrono::steady_clock::now();
    const bool stats = std::getenv("MEMRE_DAB_STATS") != nullptr;
    auto nextStats = std::chrono::steady_clock::now();
    uint64_t reportedSamples = UINT64_MAX;
    uint32_t reportedSelected = 0;

    while (true) {
        const uint32_t serviceId = input.serviceId.load();
        const auto waitForService = [&]() {
            // Selection waits for the FIC, so look often until it is done.
            const auto waitMs = std::chrono::milliseconds(selected == serviceId ? 100 : 10);
            std::unique_lock<std::mutex> lock(wakeMutex);
            wakeCv.wait_for(lock, waitMs, [&]() { return input.serviceId.load() != serviceId; });
        };
        // While no IQ arrives (parked sidecar) nothing can change. Stay silent
        // so that the unread event pipe never fills up.
        const uint64_t samplesNow = input.samplesRead.load();
        if (samplesNow == reportedSamples && serviceId == reportedSelected) {
            waitForService();
            continue;
        }
        receiver.expectService(serviceId);
        const auto serviceList = receiver.getServiceList();
        std::vector<Service> audioServices;
        nlohmann::json services = nlohmann::json::array();

        for (const auto& service : serviceList) {
            for (const auto& component : receiver.getComponents(service)) {
                if (component.transportMode() != TransportMode::Audio ||
                    !receiver.getSubchannel(component).valid()) continue;
                audioServices.push_back(service);
                services.push_back({{"id", service.serviceId},
                    {"label", service.serviceLabel.utf8_label()}});
                break;
            }
        }

        if (selected != serviceId && serviceId != 0) {
            auto targetIt = std::find_if(audioServices.begin(), audioServices.end(),
                [serviceId](const Service& s) { return s.serviceId == serviceId; });
            if (targetIt != audioServices.end()) {
                if (!bgMotEnabled) {
                    auto next = std::make_unique<Programme>(frames, serviceId, framed, true, stats);
                    if (receiver.playSingleProgramme(*next, "", *targetIt)) {
                        programmes.clear();
                        appliedMotAppTypes.clear();
                        programmes.emplace(serviceId, std::move(next));
                        selected = serviceId;
                        selectedAt = std::chrono::steady_clock::now();
                    }
                } else {
                    if (selected != 0) {
                        auto oldProg = programmes.find(selected);
                        if (oldProg != programmes.end()) {
                            oldProg->second->setAudioEnabled(false);
                        }
                        auto oldSvc = std::find_if(audioServices.begin(), audioServices.end(),
                            [selected](const Service& s) { return s.serviceId == selected; });
                        if (oldSvc != audioServices.end()) {
                            receiver.setServiceDecodeAudio(*oldSvc, false);
                        }
                    }
                    auto existing = programmes.find(serviceId);
                    if (existing != programmes.end()) {
                        existing->second->setAudioEnabled(true);
                        if (receiver.setServiceDecodeAudio(*targetIt, true)) {
                            selected = serviceId;
                            selectedAt = std::chrono::steady_clock::now();
                        }
                    } else {
                        auto next = std::make_unique<Programme>(frames, serviceId, framed, true, stats);
                        if (receiver.addServiceToDecode(*next, "", *targetIt, true)) {
                            programmes.emplace(serviceId, std::move(next));
                            selected = serviceId;
                            selectedAt = std::chrono::steady_clock::now();
                        }
                    }
                }
            }
        }

        const auto now = std::chrono::steady_clock::now();
        Programme* activeProg = nullptr;
        if (selected != 0) {
            auto it = programmes.find(selected);
            if (it != programmes.end()) activeProg = it->second.get();
        }

        // Attach sibling audio services in PAD/MOT-only mode (decodeAudio=false)
        // once the selected service has started producing audio (or 800ms elapsed).
        if (bgMotEnabled && selected != 0 && activeProg &&
            (activeProg->pcmMicros.load() > 0 || now - selectedAt >= std::chrono::milliseconds(800))) {
            for (const auto& service : audioServices) {
                if (programmes.size() >= MAX_SERVICES) break;
                if (programmes.count(service.serviceId)) continue;
                auto bg = std::make_unique<Programme>(frames, service.serviceId, framed, false, stats);
                if (receiver.addServiceToDecode(*bg, "", service, false)) {
                    programmes.emplace(service.serviceId, std::move(bg));
                }
            }
        }

        // Apply FIG 0/13 X-PAD MOT AppTy if a service advertises a non-default value.
        for (const auto& service : audioServices) {
            if (!programmes.count(service.serviceId)) continue;
            const int appTy = controller.motAppTypeFor(service.serviceId);
            auto prev = appliedMotAppTypes.find(service.serviceId);
            if (prev == appliedMotAppTypes.end() ? (appTy != 12) : (prev->second != appTy)) {
                if (receiver.setServiceMOTAppType(service, appTy)) {
                    appliedMotAppTypes[service.serviceId] = appTy;
                }
            }
        }

        const auto snapshot = nlohmann::json{
            {"ensemble", receiver.getEnsembleLabel().utf8_label()},
            {"locked", controller.locked.load()}, {"snr", controller.snr.load()}, {"valid_fibs", controller.validFibs.load()},
            {"bad_fibs", controller.badFibs.load()}, {"sync_losses", controller.syncLosses.load()},
            {"afc_hz", controller.afcHz.load()},
            {"rs_attempts", activeProg ? activeProg->rsAttempts.load() : 0},
            {"rs_failed", activeProg ? activeProg->rsFailed.load() : 0},
            {"au_crc_errors", activeProg ? activeProg->auCrcErrors.load() : 0},
            {"aac_attempts", activeProg ? activeProg->aacAttempts.load() : 0},
            {"aac_failed", activeProg ? activeProg->aacFailed.load() : 0},
            {"pcm_us", activeProg ? activeProg->pcmMicros.load() : 0},
            {"bg_services", programmes.size() > (activeProg ? 1U : 0U) ? programmes.size() - (activeProg ? 1U : 0U) : 0U},
            {"services", services}, {"selected", selected != 0 && selected == serviceId}, {"selected_service_id", selected}, {"iq_samples", samplesNow}
        }.dump();
        if (stats && now >= nextStats) {
            std::fprintf(stderr, "DAB_STATS %s\n", snapshot.c_str());
            nextStats = now + std::chrono::seconds(1);
        }
        frames.send('S', snapshot.data(), snapshot.size());
        reportedSamples = samplesNow;
        reportedSelected = selected;
        waitForService();
    }
}
}
