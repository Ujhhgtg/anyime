module;

#include <arpa/inet.h>
#include <poll.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>

#include <fcitx-utils/event.h>
#include <fcitx-utils/log.h>
#include <fcitx-utils/misc.h>
#define JSON_NOEXCEPTION
#include <nlohmann/json.hpp>

export module anyime.fcitx.socket;

import std;

export class Socket {
public:
  using Json = nlohmann::json;

  Socket(fcitx::EventLoop &loop, std::function<void(const Json &)> onMessage);
  ~Socket();
  bool send(const Json &message);
  bool pollOnce(int timeoutMs);

private:
  bool connect();
  void retry();
  void disconnect();
  bool flush();
  bool io(fcitx::IOEventFlags flags);
  bool receive(bool *delivered = nullptr);

  fcitx::EventLoop &loop_;
  std::function<void(const Json &)> onMessage_;
  std::unique_ptr<fcitx::EventSourceIO> watcher_;
  std::unique_ptr<fcitx::EventSourceTime> retry_;
  std::string input_;
  std::string output_;
  int fd_ = -1;
  int retries_ = 0;
};

namespace {
constexpr size_t maxFrame = 64 * 1024;
constexpr fcitx::IOEventFlags inputFlags{
    fcitx::IOEventFlag::In, fcitx::IOEventFlag::Err, fcitx::IOEventFlag::Hup};
} // namespace

Socket::Socket(fcitx::EventLoop &loop,
               std::function<void(const Json &)> onMessage)
    : loop_(loop), onMessage_(std::move(onMessage)) {}

Socket::~Socket() { disconnect(); }

bool Socket::send(const Json &message) {
  const auto body =
      message.dump(-1, ' ', false, Json::error_handler_t::replace);
  if (body.size() > maxFrame || output_.size() > maxFrame * 4) {
    return false;
  }
  const auto size = htonl(static_cast<uint32_t>(body.size()));
  std::string frame;
  frame.reserve(sizeof(size) + body.size());
  frame.append(reinterpret_cast<const char *>(&size), sizeof(size));
  frame += body;
  output_ += frame;
  if (fd_ >= 0) {
    if (flush()) {
      return true;
    }
    output_ = std::move(frame);
  }
  if (retry_ && retry_->isEnabled()) {
    return true;
  }
  if (connect()) {
    flush();
    return true;
  }
  const auto *overridePath = std::getenv("ANYIME_DAEMON");
  fcitx::startProcess(
      {overridePath && *overridePath ? overridePath : "anyime-daemon",
       "serve"});
  retries_ = 40;
  retry();
  return true;
}

bool Socket::flush() {
  while (fd_ >= 0 && !output_.empty()) {
    const auto count =
        ::send(fd_, output_.data(), output_.size(), MSG_NOSIGNAL);
    if (count > 0) {
      output_.erase(0, static_cast<size_t>(count));
    } else if (count < 0 && errno == EINTR) {
      continue;
    } else if (count < 0 && (errno == EAGAIN || errno == EWOULDBLOCK)) {
      break;
    } else {
      disconnect();
      return false;
    }
  }
  if (watcher_) {
    watcher_->setEvents(output_.empty() ? inputFlags
                                        : (inputFlags | fcitx::IOEventFlag::Out));
  }
  return fd_ >= 0;
}

bool Socket::pollOnce(int timeoutMs) {
  if (fd_ < 0 || timeoutMs <= 0) {
    return false;
  }
  const auto deadline =
      fcitx::now(CLOCK_MONOTONIC) + static_cast<uint64_t>(timeoutMs) * 1000;
  while (fd_ >= 0) {
    if (!output_.empty() && !flush()) {
      return false;
    }
    const auto now = fcitx::now(CLOCK_MONOTONIC);
    if (now >= deadline) {
      return false;
    }
    pollfd pfd{};
    pfd.fd = fd_;
    pfd.events = POLLIN | (output_.empty() ? 0 : POLLOUT);
    const int waitMs = static_cast<int>((deadline - now + 999) / 1000);
    const int ready = ::poll(&pfd, 1, waitMs);
    if (ready < 0) {
      if (errno == EINTR) {
        continue;
      }
      return false;
    }
    if (ready == 0) {
      return false;
    }
    if ((pfd.revents & POLLOUT) && !flush()) {
      return false;
    }
    if (pfd.revents & POLLIN) {
      bool delivered = false;
      if (!receive(&delivered)) {
        disconnect();
        return false;
      }
      if (delivered) {
        return true;
      }
    }
    if (pfd.revents & (POLLERR | POLLHUP)) {
      disconnect();
      return false;
    }
  }
  return false;
}

bool Socket::connect() {
  const auto *runtime = std::getenv("XDG_RUNTIME_DIR");
  if (!runtime || *runtime != '/') {
    return false;
  }
  const std::string path = std::string(runtime) + "/anyime/daemon.sock";
  sockaddr_un address{};
  address.sun_family = AF_UNIX;
  if (path.size() >= sizeof(address.sun_path)) {
    return false;
  }
  std::memcpy(address.sun_path, path.c_str(), path.size() + 1);
  fd_ = ::socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC | SOCK_NONBLOCK, 0);
  if (fd_ < 0) {
    return false;
  }
  if (::connect(fd_, reinterpret_cast<const sockaddr *>(&address),
                sizeof(address)) < 0) {
    ::close(fd_);
    fd_ = -1;
    return false;
  }
  auto flags = inputFlags;
  if (!output_.empty()) {
    flags |= fcitx::IOEventFlag::Out;
  }
  watcher_ = loop_.addIOEvent(
      fd_, flags, [this](auto *, int, auto events) { return io(events); });
  return true;
}

void Socket::retry() {
  retry_ = loop_.addTimeEvent(
      CLOCK_MONOTONIC, fcitx::now(CLOCK_MONOTONIC) + 50000, 0,
      [this](auto *timer, uint64_t) {
        if (connect()) {
          timer->setEnabled(false);
        } else if (--retries_ == 0) {
          timer->setEnabled(false);
          output_.clear();
          FCITX_WARN() << "AnyIME daemon socket did not become available";
        } else {
          timer->setNextInterval(50000);
        }
        return true;
      });
}

void Socket::disconnect() {
  watcher_.reset();
  if (fd_ >= 0) {
    ::close(fd_);
    fd_ = -1;
  }
  input_.clear();
  output_.clear();
}

bool Socket::io(fcitx::IOEventFlags flags) {
  if (flags.test(fcitx::IOEventFlag::Out) && !output_.empty() && !flush()) {
    return false;
  }
  if ((flags.test(fcitx::IOEventFlag::In) && !receive()) ||
      flags.testAny(fcitx::IOEventFlags{fcitx::IOEventFlag::Hup,
                                        fcitx::IOEventFlag::Err})) {
    disconnect();
    return false;
  }
  return true;
}

bool Socket::receive(bool *delivered) {
  char bytes[8192];
  const auto count = ::recv(fd_, bytes, sizeof(bytes), 0);
  if (count <= 0) {
    return count < 0 && (errno == EAGAIN || errno == EINTR);
  }
  input_.append(bytes, static_cast<size_t>(count));
  while (input_.size() >= 4) {
    uint32_t wireSize;
    std::memcpy(&wireSize, input_.data(), 4);
    const auto size = ntohl(wireSize);
    if (size == 0 || size > maxFrame) {
      return false;
    }
    if (input_.size() < 4 + size) {
      break;
    }
    auto value = Json::parse(input_.begin() + 4, input_.begin() + 4 + size,
                             nullptr, false);
    input_.erase(0, 4 + size);
    if (!value.is_object()) {
      return false;
    }
    if (delivered) {
      *delivered = true;
    }
    onMessage_(value);
  }
  return true;
}
