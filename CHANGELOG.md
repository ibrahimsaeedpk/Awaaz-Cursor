# Changelog / تبدیلیوں کی فہرست

## 0.1.0-beta.1 — source release candidate

### English

Added:

- Windows Tauri desktop app with an Urdu, English, and Roman Urdu interface.
- Hold-to-talk, double-tap explain, Right Ctrl alternative, typed fallback, pause, repeat, back, next, and cancel controls.
- One-step spoken guidance with a per-monitor pointer, dimmed overlay, and caption.
- Windows UI Automation context capture, sensitive-app blocking, password-field suppression, and fresh target resolution.
- Anthropic, Gemini, OpenAI-compatible LLM, Uplift/OpenAI-compatible STT, and Uplift/Windows SAPI TTS adapters.
- Windows Credential Manager key storage, strict settings validation, and atomic settings writes.
- Hardened provider HTTP with DNS pinning, public-address enforcement, redirect blocking, bounded responses, and local-only loopback rules.
- Untrusted-data JSON containment, strict guide schema validation, and multilingual unsafe-instruction rejection.
- Memory-only 20-session history containing transcript, answer, and steps.
- Bounded structured diagnostic logging with 5 MB rotation.
- Bounded fixed-phrase audio caching and local spoken fallback for connectivity failures.
- Bundled Noto Nastaliq Urdu font and its OFL license.
- Frontend overlay-model tests, Rust regression tests, project documentation, and Windows CI configuration.

Security invariants:

- No click or keystroke injection.
- No screenshot, audio, or transcript persistence.
- No API-key readback, settings export, or logging.
- No telemetry, hosted backend, runtime plugins, remote code, or auto-updater.

Not yet claimed as complete:

- The 60 recorded benchmark cases and target-hit/latency gates.
- Live provider, microphone, global-hook, tutorial, and first-time-user acceptance runs.
- Recorded demo media and a signed installer.

### اردو

شامل:

- اردو، انگریزی اور رومن اردو انٹرفیس کے ساتھ ونڈوز ڈیسک ٹاپ ایپ۔
- ہاٹ کی سے سوال، دو بار دباکر وضاحت، دائیں Ctrl کا متبادل، تحریری سوال، وقفہ، تکرار، واپسی، اگلا قدم اور منسوخی کے کنٹرولز۔
- ایک وقت میں ایک قدم، بولتے ہوئے رہنمائی، مانیٹر کے مطابق اشارہ، مدھم اوورلے اور کیپشن۔
- UI Automation سے اسکرین سیاق، حساس ایپوں کی بندش، پاس ورڈ خانے پر تصویر کی بندش اور تازہ target resolution۔
- Anthropic، Gemini، OpenAI-compatible LLM، Uplift/OpenAI-compatible STT اور Uplift/ونڈوز SAPI TTS۔
- Credential Manager میں کیاں، مضبوط settings validation اور atomic سیٹنگ نوایس۔
- DNS pinning، عوامی address کی جانچ، redirects کی بندش، bounded responses اور local-only قواعد کے ساتھ محفوظ HTTP۔
- اسکرین ڈیٹا کے لیے JSON containment، strict guide schema اور اردو/رومن اردو میں خطرناک ہدایت کی جانچ۔
- میموری میں آخری 20 سیشن، جن میں سوال، جواب اور قدم شامل ہیں۔
- 5 MB rotation والے محدود ڈائیگنوسٹک لاگز۔
- محدود fixed-phrase audio cache اور انٹرنیٹ نہ ملنے پر مقامی بولتے ہوئے پیغام۔
- Noto Nastaliq اردو فونٹ اور OFL لائسنس۔
- Frontend/Rust ٹیسٹس، پروجیکٹ دستاویزات اور ونڈوز CI۔

حفاظت کے اصول:

- کسی دوسری ایپ میں کلک یا کی اسٹروک نہیں بھیجا جاتا۔
- اسکرین شاٹ، آواز یا سوال ڈسک پر محفوظ نہیں ہوتا۔
- API کی واپس نہیں پڑھی جاتی، سیٹنگ میں نہیں لکھی جاتی اور لاگ میں نہیں آتی۔
- ٹیلی میٹری، hosted backend، رن ٹائم پلگ ان، ریموٹ کوڈ یا خودکار اپ ڈیٹ نہیں۔

ابھی تک تصدیق نہیں ہوئی:

- 60 recorded benchmark cases اور hit-rate/latency کے معیار۔
- حقیقی provider، مائیکروفون، global hooks، tutorial اور نئے صارفین کے acceptance tests۔
- ریکارڈ شدہ demo اور signed installer۔
