module;

#include <fcitx-config/configuration.h>
#include <fcitx-config/option.h>
#include <fcitx-utils/log.h>
#include <fcitx/addonfactory.h>
#include <fcitx/addonmanager.h>
#include <fcitx/candidatelist.h>
#include <fcitx/inputcontext.h>
#include <fcitx/inputcontextmanager.h>
#include <fcitx/inputmethodengine.h>
#include <fcitx/inputpanel.h>
#include <fcitx/instance.h>

export module anyime.fcitx;

import std;
import anyime.fcitx.socket;

namespace {
using Json = Socket::Json;
using namespace fcitx;

const Json *field(const Json &object, std::string_view key) {
  const auto item = object.find(key);
  return item == object.end() ? nullptr : std::addressof(*item);
}

template <typename T>
const T *fieldAs(const Json &object, std::string_view key) {
  const auto *item = field(object, key);
  return item ? item->get_ptr<const T *>() : nullptr;
}

FCITX_CONFIGURATION(
    Settings,
    Option<bool> cloudInput{this, "CloudInput",
                            "WeType cloud candidates (sends composing Pinyin)",
                            false};
    Option<int, IntConstrain> pageSize{
        this, "PageSize", "Candidates per page", 5, IntConstrain(1, 10)};
    Option<bool> chinese{this, "Chinese", "Start in Chinese mode", true};
    Option<bool> traditional{this, "Traditional", "Traditional Chinese", false};
    Option<bool> fullWidth{this, "FullWidth", "Full-width letters and digits",
                           false};
    Option<bool> punctuation{this, "ChinesePunctuation", "Chinese punctuation",
                             true};
    Option<bool> zZh{this, "ZZh", "z / zh", false};
    Option<bool> cCh{this, "CCh", "c / ch", false};
    Option<bool> sSh{this, "SSh", "s / sh", false};
    Option<bool> nL{this, "NL", "n / l", false};
    Option<bool> rL{this, "RL", "r / l", false};
    Option<bool> hF{this, "HF", "h / f", false};
    Option<bool> gK{this, "GK", "g / k", false};
    Option<bool> anAng{this, "AnAng", "an / ang", false};
    Option<bool> enEng{this, "EnEng", "en / eng", false};
    Option<bool> inIng{this, "InIng", "in / ing", false};
    Option<bool> ianIang{this, "IanIang", "ian / iang", false};
    Option<bool> uanUang{this, "UanUang", "uan / uang", false};
    Option<bool> onOng{this, "OnOng", "on / ong", false};
    Option<bool> huiFei{this, "HuiFei", "hui / fei", false};
    Option<bool> huangWang{this, "HuangWang", "huang / wang", false};
    Option<bool> unOng{this, "UnOng", "un / ong", false};
    Option<bool> unIong{this, "UnIong", "un / iong", false};
    Option<bool> anAi{this, "AnAi", "an / ai", false};
    Option<bool> engOng{this, "EngOng", "eng / ong", false};
    KeyListOption languageKey{
        this,
        "ToggleLanguage",
        "Switch Chinese / English",
        {Key("Shift_L"), Key("Shift_R")},
        KeyConstrain(KeyConstrainFlags{KeyConstrainFlag::AllowModifierOnly,
                                       KeyConstrainFlag::AllowModifierLess})};
    KeyListOption traditionalKey{this,
                                 "ToggleTraditional",
                                 "Switch simplified / traditional",
                                 {Key("Control+Shift+F")},
                                 KeyConstrain(KeyConstrainFlags{})};
    KeyListOption widthKey{this,
                           "ToggleWidth",
                           "Switch full / half width",
                           {Key("Shift+space")},
                           KeyConstrain(KeyConstrainFlags{})};
    KeyListOption punctuationKey{this,
                                 "TogglePunctuation",
                                 "Switch Chinese / English punctuation",
                                 {Key("Control+period")},
                                 KeyConstrain(KeyConstrainFlags{})};
    KeyListOption prevPageKey{
        this,
        "PrevPage",
        "Previous candidate page",
        {Key("Page_Up"), Key("minus")},
        KeyConstrain(KeyConstrainFlags{KeyConstrainFlag::AllowModifierLess})};
    KeyListOption nextPageKey{
        this,
        "NextPage",
        "Next candidate page",
        {Key("Page_Down"), Key("equal")},
        KeyConstrain(KeyConstrainFlags{KeyConstrainFlag::AllowModifierLess})};
    KeyListOption prevCandidateKey{
        this,
        "PrevCandidate",
        "Previous candidate",
        {Key("Up"), Key("Shift+Tab")},
        KeyConstrain(KeyConstrainFlags{KeyConstrainFlag::AllowModifierLess})};
    KeyListOption nextCandidateKey{
        this,
        "NextCandidate",
        "Next candidate",
        {Key("Down"), Key("Tab")},
        KeyConstrain(KeyConstrainFlags{KeyConstrainFlag::AllowModifierLess})};);

constexpr std::array<std::pair<const char *, Option<bool> Settings::*>, 19>
    fuzzySettings{{
        std::pair{"z_zh", &Settings::zZh},
        {"c_ch", &Settings::cCh},
        {"s_sh", &Settings::sSh},
        {"n_l", &Settings::nL},
        {"r_l", &Settings::rL},
        {"h_f", &Settings::hF},
        {"g_k", &Settings::gK},
        {"an_ang", &Settings::anAng},
        {"en_eng", &Settings::enEng},
        {"in_ing", &Settings::inIng},
        {"ian_iang", &Settings::ianIang},
        {"uan_uang", &Settings::uanUang},
        {"on_ong", &Settings::onOng},
        {"hui_fei", &Settings::huiFei},
        {"huang_wang", &Settings::huangWang},
        {"un_ong", &Settings::unOng},
        {"un_iong", &Settings::unIong},
        {"an_ai", &Settings::anAi},
        {"eng_ong", &Settings::engOng},
    }};

struct Context : InputContextProperty {
  std::string input;
  std::string selectedText;
  std::string selectedInput;
  bool initialized = false;
  bool chinese = true;
  bool traditional = false;
  bool fullWidth = false;
  bool punctuation = true;
  bool singleQuote = false;
  bool doubleQuote = false;
  KeySym modifier = FcitxKey_None;
  bool waiting = false;
  std::optional<int> pendingSelection;
  bool commitInputIfEmpty = false;
  std::string pendingPunct;
};

class Word final : public CandidateWord {
public:
  Word(const std::string &text, std::function<void(InputContext *)> select,
       bool cloud = false)
      : CandidateWord(Text(text)), select_(std::move(select)) {
    if (cloud) {
      setComment(Text("☁"));
    }
  }

  void select(InputContext *context) const override { select_(context); }

private:
  std::function<void(InputContext *)> select_;
};

class AnyIme final : public InputMethodEngine {
public:
  explicit AnyIme(Instance *instance)
      : socket_(instance->eventLoop(),
                [this](const Json &message) { receive(message); }) {
    instance->inputContextManager().registerProperty("anyime", &contexts_);
    socket_.send({{"type", "get_config"}});
    socket_.pollOnce(50);
  }

  void reloadConfig() override {
    socket_.send({{"type", "get_config"}});
    socket_.pollOnce(50);
  }

  const Configuration *getConfig() const override { return &settings_; }

  void setConfig(const RawConfig &newConfig) override {
    settings_.load(newConfig, true);
    Json fuzzy = Json::array();
    for (const auto &[id, option] : fuzzySettings) {
      if (*(settings_.*option)) {
        fuzzy.push_back(id);
      }
    }
    const auto keys = [](const KeyList &values) {
      std::vector<std::string> list;
      for (const auto &key : values) {
        list.push_back(key.toString());
      }
      return list;
    };
    socket_.send({{"type", "set_config"},
                  {"config",
                   {
                       {"fuzzy", fuzzy},
                       {"cloud_input", *settings_.cloudInput},
                       {"page_size", std::clamp(*settings_.pageSize, 1, 10)},
                       {"chinese_by_default", *settings_.chinese},
                       {"traditional", *settings_.traditional},
                       {"full_width", *settings_.fullWidth},
                       {"chinese_punctuation", *settings_.punctuation},
                       {"toggle_language", keys(*settings_.languageKey)},
                       {"toggle_traditional", keys(*settings_.traditionalKey)},
                       {"toggle_width", keys(*settings_.widthKey)},
                       {"toggle_punctuation", keys(*settings_.punctuationKey)},
                       {"prev_page", keys(*settings_.prevPageKey)},
                       {"next_page", keys(*settings_.nextPageKey)},
                       {"prev_candidate", keys(*settings_.prevCandidateKey)},
                       {"next_candidate", keys(*settings_.nextCandidateKey)},
                   }}});
    if (auto *context = active_.get()) {
      applySettings(state(context));
      refresh(context);
    }
  }

  void activate(const InputMethodEntry &, InputContextEvent &event) override {
    auto *context = event.inputContext();
    active_ = context->watch();
    auto &current = state(context);
    if (!current.initialized) {
      applySettings(current);
    }
  }

  void reset(const InputMethodEntry &, InputContextEvent &event) override {
    clear(event.inputContext());
  }

  std::string subMode(const InputMethodEntry &,
                      InputContext &context) override {
    const auto &current = state(&context);
    return current.chinese ? (current.traditional ? "繁" : "简") : "EN";
  }

  void keyEvent(const InputMethodEntry &, KeyEvent &event) override;

private:
  Context &state(InputContext *context) {
    return *context->propertyFor(&contexts_);
  }
  void receive(const Json &message);
  void refresh(InputContext *context);
  void clear(InputContext *context);
  void choose(InputContext *context, const std::string &text, size_t consumed);
  std::unique_ptr<CommonCandidateList> makeCandidateList() const;
  void applySettings(Context &current) {
    current.initialized = true;
    current.chinese = *settings_.chinese;
    current.traditional = *settings_.traditional;
    current.fullWidth = *settings_.fullWidth;
    current.punctuation = *settings_.punctuation;
  }

  FactoryFor<Context> contexts_{[](InputContext &) { return new Context; }};
  Settings settings_;
  Socket socket_;
  TrackableObjectReference<InputContext> active_;
  TrackableObjectReference<InputContext> pending_;
  uint64_t revision_ = 0;
};

void AnyIme::receive(const Json &message) {
  const auto *type = fieldAs<std::string>(message, "type");
  if (!type) {
    return;
  }
  if (*type == "config") {
    const auto *config = field(message, "config");
    if (!config || !config->is_object()) {
      return;
    }
    const auto setBool = [&](Option<bool> &option, std::string_view key) {
      if (const auto *value = fieldAs<bool>(*config, key)) {
        option.setValue(*value);
      }
    };
    setBool(settings_.cloudInput, "cloud_input");
    if (const auto *size = fieldAs<Json::number_unsigned_t>(*config, "page_size")) {
      settings_.pageSize.setValue(
          std::clamp(static_cast<int>(*size), 1, 10));
    } else if (const auto *size =
                   fieldAs<Json::number_integer_t>(*config, "page_size")) {
      settings_.pageSize.setValue(
          std::clamp(static_cast<int>(*size), 1, 10));
    }
    setBool(settings_.chinese, "chinese_by_default");
    setBool(settings_.traditional, "traditional");
    setBool(settings_.fullWidth, "full_width");
    setBool(settings_.punctuation, "chinese_punctuation");
    if (const auto *fuzzy = fieldAs<Json::array_t>(*config, "fuzzy")) {
      for (const auto &[id, option] : fuzzySettings) {
        (settings_.*option)
            .setValue(std::ranges::find(*fuzzy, id) != fuzzy->end());
      }
    }
    const auto setKeys = [&](KeyListOption &option, std::string_view name) {
      const auto *values = fieldAs<Json::array_t>(*config, name);
      if (!values) {
        return;
      }
      KeyList list;
      for (const auto &value : *values) {
        const auto *keyName = value.get_ptr<const std::string *>();
        if (!keyName) {
          return;
        }
        list.emplace_back(*keyName);
      }
      option.setValue(std::move(list));
    };
    setKeys(settings_.languageKey, "toggle_language");
    setKeys(settings_.traditionalKey, "toggle_traditional");
    setKeys(settings_.widthKey, "toggle_width");
    setKeys(settings_.punctuationKey, "toggle_punctuation");
    setKeys(settings_.prevPageKey, "prev_page");
    setKeys(settings_.nextPageKey, "next_page");
    setKeys(settings_.prevCandidateKey, "prev_candidate");
    setKeys(settings_.nextCandidateKey, "next_candidate");
    if (auto *context = active_.get();
        context && state(context).input.empty()) {
      applySettings(state(context));
    }
    return;
  }
  if (*type == "error") {
    if (const auto *error = fieldAs<std::string>(message, "message")) {
      FCITX_WARN() << "AnyIME daemon: " << *error;
    }
    return;
  }
  const bool cloud = *type == "cloud_candidates";
  if (*type != "candidates" && !cloud) {
    return;
  }
  auto *context = pending_.get();
  const auto *id = fieldAs<Json::number_unsigned_t>(message, "id");
  const auto *rows = fieldAs<Json::array_t>(message, "candidates");
  if (!id || *id != revision_ || !rows || !context || !context->hasFocus()) {
    return;
  }
  if (cloud) {
    auto list = std::dynamic_pointer_cast<CommonCandidateList>(
        context->inputPanel().candidateList());

    auto &current = state(context);
    const bool promote =
        !list || (list->currentPage() == 0 && list->globalCursorIndex() <= 0);
    const int firstCloud = list ? std::min(1, list->totalSize()) : 0;
    struct CloudWord {
      std::string text;
      size_t count;
      std::optional<int> localIndex;
    };
    std::vector<CloudWord> additions;
    for (const auto &row : *rows) {
      const auto *text = fieldAs<std::string>(row, "text");
      const auto *count = fieldAs<Json::number_unsigned_t>(row, "consumed");
      if (!text || text->empty() || !count || *count == 0 ||
          *count > current.input.size())
        continue;
      std::optional<int> duplicate;
      for (int i = 0; list && i < list->totalSize(); ++i) {
        if (list->candidateFromAll(i).text().toString() == *text) {
          duplicate = i;
          break;
        }
      }
      if (!duplicate || (promote && *duplicate >= firstCloud)) {
        additions.push_back({*text, *count, duplicate});
        if (additions.size() == 2)
          break;
      }
    }
    if (additions.empty())
      return;
    auto fresh = std::unique_ptr<CommonCandidateList>();
    if (!list) {
      fresh = makeCandidateList();
    }
    auto *target = fresh ? fresh.get() : list.get();
    const int cursor = target->globalCursorIndex();
    // Add cloud candidates on the first page without changing the default
    // selection. After explicit navigation, leave the currently displayed page
    // intact.
    std::vector<int> replaced;
    for (const auto &word : additions) {
      if (word.localIndex)
        replaced.push_back(*word.localIndex);
    }
    std::ranges::sort(replaced, std::greater{});
    for (int index : replaced)
      target->remove(index);
    int position = promote ? firstCloud : target->totalSize();
    for (const auto &[text, count, localIndex] : additions) {
      target->insert(position++, std::make_unique<Word>(
                                     text,
                                     [this, text, count](InputContext *ic) {
                                       choose(ic, text, count);
                                     },
                                     true));
    }
    target->setGlobalCursorIndex(std::max(cursor, 0));
    if (fresh)
      context->inputPanel().setCandidateList(std::move(fresh));
    context->updateUserInterface(UserInterfaceComponent::InputPanel);
    return;
  }
  auto &current = state(context);
  current.waiting = false;
  const auto pendingSelection = std::exchange(current.pendingSelection, {});
  const auto commitIfEmpty = std::exchange(current.commitInputIfEmpty, false);
  const auto pendingPunct = std::exchange(current.pendingPunct, {});
  auto list = makeCandidateList();
  for (const auto &candidate : *rows) {
    const auto *text = fieldAs<std::string>(candidate, "text");
    const auto *consumed =
        fieldAs<Json::number_unsigned_t>(candidate, "consumed");
    if (!text || text->empty() || !consumed || *consumed == 0 ||
        *consumed > current.input.size()) {
      continue;
    }
    list->append<Word>(
        *text, [this, word = *text, count = *consumed](InputContext *target) {
          choose(target, word, count);
        });
  }
  if (pendingSelection) {
    const int index = *pendingSelection;
    if (index >= 0 && index < list->totalSize()) {
      list->candidate(index).select(context);
      if (!pendingPunct.empty()) {
        if (!current.input.empty()) {
          context->commitString(current.selectedText + current.input);
          clear(context);
        }
        context->commitString(pendingPunct);
      }
      return;
    }
    if (commitIfEmpty) {
      context->commitString(current.selectedText + current.input +
                            pendingPunct);
      clear(context);
      return;
    }
  }
  if (list->totalSize()) {
    list->setGlobalCursorIndex(0);
    context->inputPanel().setCandidateList(std::move(list));
  } else {
    context->inputPanel().setCandidateList(nullptr);
  }
  context->updateUserInterface(UserInterfaceComponent::InputPanel);
}

std::unique_ptr<CommonCandidateList> AnyIme::makeCandidateList() const {
  static constexpr std::array<const char *, 10> labels{
      "1", "2", "3", "4", "5", "6", "7", "8", "9", "0"};
  const int pageSize = std::clamp(*settings_.pageSize, 1, 10);
  auto list = std::make_unique<CommonCandidateList>();
  list->setPageSize(pageSize);
  KeyList keys;
  keys.reserve(static_cast<size_t>(pageSize));
  for (int i = 0; i < pageSize; ++i) {
    keys.emplace_back(labels[static_cast<size_t>(i)]);
  }
  list->setSelectionKey(keys);
  return list;
}

void AnyIme::refresh(InputContext *context) {
  auto &current = state(context);
  ++revision_;
  current.waiting = false;
  current.pendingSelection.reset();
  current.commitInputIfEmpty = false;
  current.pendingPunct.clear();
  if (current.input.empty()) {
    context->inputPanel().reset();
    socket_.send({{"type", "cancel"}});
    context->updatePreedit();
    context->updateUserInterface(UserInterfaceComponent::InputPanel);
    return;
  }
  const auto composition = current.selectedText + current.input;
  Text text(composition, TextFormatFlag::Underline);
  text.setCursor(static_cast<int>(composition.size()));
  const bool clientPreedit =
      context->capabilityFlags().test(CapabilityFlag::Preedit);
  if (clientPreedit) {
    context->inputPanel().setClientPreedit(text);
    context->inputPanel().setPreedit(Text());
  } else {
    context->inputPanel().setPreedit(text);
    context->inputPanel().setClientPreedit(Text());
  }
  pending_ = context->watch();
  current.waiting = socket_.send({{"type", "search"},
                                  {"id", revision_},
                                  {"input", current.input},
                                  {"traditional", current.traditional}});
  if (!current.waiting) {
    context->inputPanel().setCandidateList(nullptr);
  }
  context->updatePreedit();
  if (!clientPreedit || !current.waiting) {
    context->updateUserInterface(UserInterfaceComponent::InputPanel);
  }
}

void AnyIme::clear(InputContext *context) {
  auto &current = state(context);
  current.input.clear();
  current.selectedText.clear();
  current.selectedInput.clear();
  current.modifier = FcitxKey_None;
  refresh(context);
}

void AnyIme::choose(InputContext *context, const std::string &text,
                    size_t consumed) {
  auto &current = state(context);
  if (!consumed || consumed > current.input.size()) {
    return;
  }
  current.selectedInput += current.input.substr(0, consumed);
  current.selectedText += text;
  current.input.erase(0, consumed);
  if (!current.input.empty()) {
    refresh(context);
    return;
  }
  socket_.send({{"type", "learn"},
                {"input", current.selectedInput},
                {"text", current.selectedText},
                {"traditional", current.traditional}});
  context->commitString(current.selectedText);
  clear(context);
}

std::string punct(KeySym symbol, Context &current) {
  if (!current.punctuation) {
    return {};
  }
  switch (symbol) {
  case FcitxKey_period:
    return "。";
  case FcitxKey_comma:
    return "，";
  case FcitxKey_question:
    return "？";
  case FcitxKey_exclam:
    return "！";
  case FcitxKey_semicolon:
    return "；";
  case FcitxKey_colon:
    return "：";
  case FcitxKey_bracketleft:
    return "【";
  case FcitxKey_bracketright:
    return "】";
  case FcitxKey_parenleft:
    return "（";
  case FcitxKey_parenright:
    return "）";
  case FcitxKey_backslash:
    return "、";
  case FcitxKey_less:
    return "《";
  case FcitxKey_greater:
    return "》";
  case FcitxKey_asciicircum:
    return "……";
  case FcitxKey_underscore:
    return "——";
  case FcitxKey_apostrophe:
    current.singleQuote = !current.singleQuote;
    return current.singleQuote ? "‘" : "’";
  case FcitxKey_quotedbl:
    current.doubleQuote = !current.doubleQuote;
    return current.doubleQuote ? "“" : "”";
  default:
    return {};
  }
}

void AnyIme::keyEvent(const InputMethodEntry &, KeyEvent &event) {
  auto *context = event.inputContext();
  auto &current = state(context);
  if (context->capabilityFlags().testAny(CapabilityFlag::PasswordOrSensitive)) {
    return;
  }
  const auto key = event.key();
  if (event.isRelease()) {
    if (current.modifier != FcitxKey_None && current.modifier == key.sym()) {
      clear(context);
      current.chinese = !current.chinese;
      event.filterAndAccept();
    }
    current.modifier = FcitxKey_None;
    return;
  }
  if (key.isModifier() && Key(key.sym()).checkKeyList(*settings_.languageKey)) {
    current.modifier = key.sym();
    return;
  }
  current.modifier = FcitxKey_None;
  if (key.checkKeyList(*settings_.languageKey)) {
    clear(context);
    current.chinese = !current.chinese;
  } else if (key.checkKeyList(*settings_.traditionalKey)) {
    current.traditional = !current.traditional;
    refresh(context);
  } else if (key.checkKeyList(*settings_.widthKey)) {
    current.fullWidth = !current.fullWidth;
  } else if (key.checkKeyList(*settings_.punctuationKey)) {
    current.punctuation = !current.punctuation;
  } else if (!current.chinese) {
    return;
  } else {
    const auto symbol = key.sym();
    const bool plain = !key.states().testAny(
        KeyStates{KeyState::Ctrl, KeyState::Alt, KeyState::Super});
    auto candidates =
        current.waiting
            ? std::shared_ptr<CommonCandidateList>{}
            : std::dynamic_pointer_cast<CommonCandidateList>(
                  context->inputPanel().candidateList());
    const int digit = key.digitSelection();
    const int pageSize = std::clamp(*settings_.pageSize, 1, 10);
    if (!current.input.empty() &&
        (key.checkKeyList(*settings_.nextPageKey) ||
         key.checkKeyList(*settings_.prevPageKey) ||
         key.checkKeyList(*settings_.nextCandidateKey) ||
         key.checkKeyList(*settings_.prevCandidateKey))) {
      if (candidates) {
        if (key.checkKeyList(*settings_.nextPageKey)) {
          if (candidates->hasNext())
            candidates->next();
        } else if (key.checkKeyList(*settings_.prevPageKey)) {
          if (candidates->hasPrev())
            candidates->prev();
        } else if (key.checkKeyList(*settings_.nextCandidateKey)) {
          candidates->nextCandidate();
        } else if (key.checkKeyList(*settings_.prevCandidateKey)) {
          candidates->prevCandidate();
        }
        context->updateUserInterface(UserInterfaceComponent::InputPanel);
      }
    } else if (plain && candidates && digit >= 0 && digit < candidates->size()) {
      candidates->candidate(digit).select(context);
    } else if (plain && !current.input.empty() && current.waiting &&
               digit >= 0 && digit < pageSize) {
      current.pendingSelection = digit;
      current.commitInputIfEmpty = false;
      current.pendingPunct.clear();
    } else if (!current.input.empty() && key.check(FcitxKey_space)) {
      if (candidates && candidates->size()) {
        candidates->candidate(std::max(candidates->cursorIndex(), 0))
            .select(context);
      } else if (current.waiting) {
        current.pendingSelection = 0;
        current.commitInputIfEmpty = true;
        current.pendingPunct.clear();
      } else {
        context->commitString(current.selectedText + current.input);
        clear(context);
      }
    } else if (!current.input.empty() && key.check(FcitxKey_BackSpace)) {
      current.input.pop_back();
      if (current.input.empty()) {
        current.input = std::exchange(current.selectedInput, {});
        current.selectedText.clear();
      }
      refresh(context);
    } else if (!current.input.empty() && key.check(FcitxKey_Escape)) {
      clear(context);
    } else if (!current.input.empty() && key.check(FcitxKey_Return)) {
      context->commitString(current.selectedText + current.input);
      clear(context);
    } else if (plain &&
               ((symbol >= FcitxKey_a && symbol <= FcitxKey_z) ||
                (key.check(FcitxKey_apostrophe) && !current.input.empty() &&
                 current.input.back() != '\''))) {
      if (current.input.size() < 64) {
        current.input += static_cast<char>(symbol);
        refresh(context);
      }
    } else if (plain &&
               ((symbol >= FcitxKey_space && symbol <= FcitxKey_asciitilde))) {
      auto text = punct(symbol, current);
      if (!current.input.empty()) {
        if (text.empty()) {
          event.filterAndAccept();
          return;
        }
        if (current.waiting) {
          current.pendingSelection = 0;
          current.commitInputIfEmpty = true;
          current.pendingPunct = std::move(text);
          event.filterAndAccept();
          return;
        }
        if (candidates && candidates->size()) {
          candidates->candidate(std::max(candidates->cursorIndex(), 0))
              .select(context);
        }
        if (!current.input.empty()) {
          context->commitString(current.selectedText + current.input);
          clear(context);
        }
      }
      if (text.empty() && current.fullWidth) {
        const auto rune = symbol == FcitxKey_space ? 0x3000 : symbol + 0xfee0;
        text = Key::keySymToUTF8(static_cast<KeySym>(0x01000000 | rune));
      }
      if (text.empty()) {
        return;
      }
      context->commitString(text);
    } else {
      return;
    }
  }
  event.filterAndAccept();
}

class Factory final : public AddonFactory {
  AddonInstance *create(AddonManager *manager) override {
    return new AnyIme(manager->instance());
  }
};
} // namespace

FCITX_ADDON_FACTORY_V2_BACKWARDS(anyime, Factory)
