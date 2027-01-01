"""A software FIDO2 security key that Linux sees as a real one.

It makes a HID device through /dev/uhid, so every program that talks to USB
security keys finds it at /dev/hidraw*: browsers, credentialsd, OpenSSH,
pam_u2f, systemd. FOR TESTS ONLY: it agrees to everything by itself and keeps
its private keys in the clear.

It speaks CTAP 2.0 over CTAPHID: ES256 credentials, resident ones too, a PIN
(protocol 1) and hmac-secret. No U2F. Needs python3-cryptography.
"""
import ctypes
import hashlib
import hmac
import json
import os
import select
import struct
import time

from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.hazmat.primitives.ciphers import Cipher, algorithms, modes

AAGUID = b"tuna-test-key\0\0\0"

# CTAPHID commands, as they are in a packet.
PING, MSG, INIT, CBOR, CANCEL, KEEPALIVE, ERROR = 0x81, 0x83, 0x86, 0x90, 0x91, 0xBB, 0xBF
BROADCAST = 0xFFFFFFFF
REPORT = 64

UP, UV, AT, ED = 0x01, 0x04, 0x40, 0x80


class CtapError(Exception):
    """A CTAP2 status other than success."""

    def __init__(self, code):
        super().__init__(f"CTAP error 0x{code:02x}")
        self.code = code


INVALID_COMMAND, INVALID_CBOR, MISSING_PARAMETER = 0x01, 0x12, 0x14
CREDENTIAL_EXCLUDED, UNSUPPORTED_ALGORITHM, UNSUPPORTED_OPTION = 0x19, 0x26, 0x2B
KEEPALIVE_CANCEL, NO_CREDENTIALS, ACTION_TIMEOUT, NOT_ALLOWED = 0x2D, 0x2E, 0x2F, 0x30
PIN_INVALID, PIN_BLOCKED, PIN_AUTH_INVALID = 0x31, 0x32, 0x33
PIN_NOT_SET, PIN_REQUIRED, PIN_POLICY_VIOLATION = 0x35, 0x36, 0x37


# -- CBOR, the part CTAP uses ---------------------------------------------------

def encode(value):
    if value is False or value is True:
        return b"\xf5" if value else b"\xf4"
    if isinstance(value, int):
        return _head(0, value) if value >= 0 else _head(1, -1 - value)
    if isinstance(value, bytes):
        return _head(2, len(value)) + value
    if isinstance(value, str):
        return _head(3, len(value.encode())) + value.encode()
    if isinstance(value, list):
        return _head(4, len(value)) + b"".join(map(encode, value))
    if isinstance(value, dict):
        # CTAP's canonical order: shorter keys first, then by their bytes.
        pairs = sorted(((encode(k), encode(v)) for k, v in value.items()),
                       key=lambda pair: (pair[0][0] >> 5, len(pair[0]), pair[0]))
        return _head(5, len(pairs)) + b"".join(k + v for k, v in pairs)
    raise TypeError(f"no CBOR for {type(value)}")


def _head(major, number):
    if number < 24:
        return bytes([major << 5 | number])
    for extra, form in ((24, ">B"), (25, ">H"), (26, ">I"), (27, ">Q")):
        if number < 1 << 8 * struct.calcsize(form):
            return bytes([major << 5 | extra]) + struct.pack(form, number)
    raise ValueError("number too large for CBOR")


def decode(data):
    """The first CBOR item in `data`."""
    try:
        return _decode(data, 0)[0]
    except (IndexError, struct.error, UnicodeDecodeError, TypeError) as error:
        raise CtapError(INVALID_CBOR) from error


def _decode(data, at):
    major, extra = data[at] >> 5, data[at] & 31
    at += 1
    if major == 7:
        if extra in (20, 21, 22):
            return {20: False, 21: True, 22: None}[extra], at
        raise CtapError(INVALID_CBOR)
    number = extra
    if extra >= 24:
        form = {24: ">B", 25: ">H", 26: ">I", 27: ">Q"}.get(extra)
        if form is None:
            raise CtapError(INVALID_CBOR)
        number, = struct.unpack_from(form, data, at)
        at += struct.calcsize(form)
    if major == 0:
        return number, at
    if major == 1:
        return -1 - number, at
    if major in (2, 3):
        raw = data[at:at + number]
        if len(raw) != number:
            raise CtapError(INVALID_CBOR)
        return (bytes(raw) if major == 2 else raw.decode()), at + number
    if major == 4:
        items = []
        for _ in range(number):
            item, at = _decode(data, at)
            items.append(item)
        return items, at
    if major == 5:
        pairs = {}
        for _ in range(number):
            key, at = _decode(data, at)
            pairs[key], at = _decode(data, at)
        return pairs, at
    raise CtapError(INVALID_CBOR)


# -- the authenticator ----------------------------------------------------------

def sha256(data):
    return hashlib.sha256(data).digest()


def _aes(key, data, decrypt=False):
    if len(data) % 16:
        raise CtapError(PIN_AUTH_INVALID)
    cipher = Cipher(algorithms.AES(key), modes.CBC(bytes(16)))
    step = cipher.decryptor() if decrypt else cipher.encryptor()
    return step.update(data) + step.finalize()


def _cose(public, algorithm):
    numbers = public.public_numbers()
    return {1: 2, 3: algorithm, -1: 1, -2: numbers.x.to_bytes(32, "big"),
            -3: numbers.y.to_bytes(32, "big")}


class Authenticator:
    """Answers CTAP2 messages. `touch` waits for the person's touch and raises
    CtapError when none comes; `log` gets a dict for each request. `store` is a
    file for the credentials and the PIN; a `pin` given here replaces its PIN."""

    def __init__(self, pin=None, store=None, touch=lambda: None, log=lambda entry: None):
        self.touch, self.log, self.store = touch, log, store
        self.credentials, self.counter, self.retries = [], 0, 8
        self.pin_hash = None
        self.agreement = ec.generate_private_key(ec.SECP256R1())
        self.pin_token = os.urandom(32)
        self.next = []
        self.plugged_in = time.monotonic()
        if store and os.path.exists(store):
            with open(store) as file:
                saved = json.load(file)
            self.counter, self.retries = saved["counter"], saved["retries"]
            self.pin_hash = bytes.fromhex(saved["pin"]) or None
            self.credentials = [
                {name: bytes.fromhex(value) if name in ("id", "user", "secret") else value
                 for name, value in entry.items()} for entry in saved["credentials"]]
        if pin:
            self.pin_hash, self.retries = sha256(pin.encode())[:16], 8
            self.save()

    def save(self):
        if not self.store:
            return
        entries = [{name: value.hex() if isinstance(value, bytes) else value
                    for name, value in entry.items()} for entry in self.credentials]
        with open(os.open(self.store, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600), "w") as file:
            json.dump({"counter": self.counter, "retries": self.retries,
                       "pin": (self.pin_hash or b"").hex(), "credentials": entries}, file)

    def handle(self, message):
        """The reply to one CTAP2 message: a status byte and its CBOR."""
        names = {1: "make-credential", 2: "get-assertion", 4: "get-info", 6: "client-pin",
                 7: "reset", 8: "next-assertion"}
        command = message[0] if message else 0
        entry = {"command": names.get(command, f"0x{command:02x}")}
        try:
            request = decode(message[1:]) if len(message) > 1 else {}
            if not isinstance(request, dict):
                raise CtapError(INVALID_CBOR)
            action = {1: self.make_credential, 2: self.get_assertion, 4: self.get_info,
                      6: self.client_pin, 7: self.reset, 8: self.next_assertion}.get(command)
            if action is None:
                raise CtapError(INVALID_COMMAND)
            reply = b"\0" + (encode(answer) if (answer := action(request, entry)) else b"")
        except KeyError:
            reply = bytes([MISSING_PARAMETER])
        except CtapError as error:
            reply = bytes([error.code])
        self.log({**entry, "status": reply[0]})
        return reply

    def get_info(self, _request, _entry):
        return {1: ["FIDO_2_0"], 2: ["hmac-secret"], 3: AAGUID,
                4: {"rk": True, "up": True, "plat": False, "clientPin": self.pin_hash is not None},
                5: 1200, 6: [1]}

    def verified(self, client_data_hash, auth, protocol, needed):
        """Whether the request carries proof of the PIN."""
        if auth is None:
            if needed and self.pin_hash:
                raise CtapError(PIN_REQUIRED)
            return False
        if auth == b"":  # "Which key do you mean?": touch to choose this one.
            self.touch()
            raise CtapError(PIN_INVALID if self.pin_hash else PIN_NOT_SET)
        if not self.pin_hash:
            raise CtapError(PIN_NOT_SET)
        expected = hmac.digest(self.pin_token, client_data_hash, "sha256")[:16]
        if protocol != 1 or not hmac.compare_digest(expected, auth):
            raise CtapError(PIN_AUTH_INVALID)
        return True

    def auth_data(self, rp_id, flags, attested=b"", extensions=None):
        self.counter += 1
        tail = encode(extensions) if extensions else b""
        return (sha256(rp_id.encode()) + bytes([flags | (ED if extensions else 0)])
                + struct.pack(">I", self.counter) + attested + tail)

    def make_credential(self, request, entry):
        client_data_hash, rp, user, algorithms_ = (request[n] for n in (1, 2, 3, 4))
        options = request.get(7, {})
        entry.update(rp=rp["id"], resident=bool(options.get("rk")))
        if options.get("uv"):
            raise CtapError(UNSUPPORTED_OPTION)
        if not any(a.get("alg") == -7 for a in algorithms_):
            raise CtapError(UNSUPPORTED_ALGORITHM)
        verified = self.verified(client_data_hash, request.get(8), request.get(9), True)
        entry["pin"] = verified
        if request.get(5) and self.find(rp["id"], request[5]):
            self.touch()
            raise CtapError(CREDENTIAL_EXCLUDED)
        self.touch()
        private = ec.generate_private_key(ec.SECP256R1())
        credential = {
            "id": os.urandom(32), "rp": rp["id"], "user": user["id"],
            "name": user.get("name", ""), "display": user.get("displayName", ""),
            "resident": bool(options.get("rk")), "secret": os.urandom(32),
            "key": private.private_bytes(
                serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8,
                serialization.NoEncryption()).decode(),
        }
        if credential["resident"]:
            self.credentials = [c for c in self.credentials if not (
                c["resident"] and (c["rp"], c["user"]) == (rp["id"], user["id"]))]
        self.credentials.append(credential)
        attested = (AAGUID + struct.pack(">H", 32) + credential["id"]
                    + encode(_cose(private.public_key(), -7)))
        extensions = {"hmac-secret": True} if request.get(6, {}).get("hmac-secret") else None
        data = self.auth_data(rp["id"], UP | AT | (UV if verified else 0), attested, extensions)
        self.save()
        signature = private.sign(data + client_data_hash, ec.ECDSA(hashes.SHA256()))
        return {1: "packed", 2: data, 3: {"alg": -7, "sig": signature}}

    def find(self, rp_id, allowed):
        """The credentials for a site, newest first."""
        found = [c for c in reversed(self.credentials) if c["rp"] == rp_id]
        if allowed:
            ids = [a["id"] for a in allowed]
            return [c for c in found if c["id"] in ids]
        return [c for c in found if c["resident"]]

    def get_assertion(self, request, entry):
        rp_id, client_data_hash = request[1], request[2]
        options = request.get(5, {})
        up = options.get("up", True)
        entry.update(rp=rp_id, touch=up)
        if options.get("uv"):
            raise CtapError(UNSUPPORTED_OPTION)
        verified = self.verified(client_data_hash, request.get(6), request.get(7), False)
        entry["pin"] = verified
        found = self.find(rp_id, request.get(3))
        if up:
            self.touch()
        if not found:
            raise CtapError(NO_CREDENTIALS)
        secret = request.get(4, {}).get("hmac-secret")
        flags = (UP if up else 0) | (UV if verified else 0)
        if request.get(3):
            found = found[:1]
        replies = [self.assertion(c, client_data_hash, flags, secret, bool(request.get(3)))
                   for c in found]
        self.save()
        if len(replies) > 1:
            replies[0][5] = len(replies)
        self.next = replies[1:]
        return replies[0]

    def next_assertion(self, _request, _entry):
        if not self.next:
            raise CtapError(NOT_ALLOWED)
        return self.next.pop(0)

    def assertion(self, credential, client_data_hash, flags, secret, allowed):
        extensions = {"hmac-secret": self.hmac_secret(credential, secret)} if secret else None
        data = self.auth_data(credential["rp"], flags, b"", extensions)
        private = serialization.load_pem_private_key(credential["key"].encode(), None)
        reply = {1: {"type": "public-key", "id": credential["id"]}, 2: data,
                 3: private.sign(data + client_data_hash, ec.ECDSA(hashes.SHA256()))}
        if not allowed:
            reply[4] = {"id": credential["user"]}
            if flags & UV:  # names only for somebody who knows the PIN
                reply[4].update(name=credential["name"], displayName=credential["display"])
        return reply

    def hmac_secret(self, credential, request):
        shared = self.shared_secret(request[1])
        if not hmac.compare_digest(hmac.digest(shared, request[2], "sha256")[:16], request[3]):
            raise CtapError(PIN_AUTH_INVALID)
        salts = _aes(shared, request[2], decrypt=True)
        outputs = b"".join(hmac.digest(credential["secret"], salts[at:at + 32], "sha256")
                           for at in range(0, len(salts), 32))
        return _aes(shared, outputs)

    def shared_secret(self, cose):
        numbers = ec.EllipticCurvePublicNumbers(
            int.from_bytes(cose[-2], "big"), int.from_bytes(cose[-3], "big"), ec.SECP256R1())
        return sha256(self.agreement.exchange(ec.ECDH(), numbers.public_key()))

    def client_pin(self, request, entry):
        action = request[2]
        entry["action"] = {1: "retries", 2: "agreement", 3: "set", 4: "change",
                           5: "token"}.get(action, action)
        if action == 1:
            return {3: self.retries}
        if action == 2:
            return {1: _cose(self.agreement.public_key(), -25)}
        if request.get(1) != 1 or action not in (3, 4, 5):
            raise CtapError(INVALID_COMMAND)
        shared = self.shared_secret(request[3])
        if action == 5:
            self.check_pin(_aes(shared, request[6], decrypt=True))
            return {2: _aes(shared, self.pin_token)}
        if (action == 3) != (self.pin_hash is None):
            raise CtapError(PIN_AUTH_INVALID if action == 3 else PIN_NOT_SET)
        signed = request[5] + (request[6] if action == 4 else b"")
        if not hmac.compare_digest(hmac.digest(shared, signed, "sha256")[:16], request[4]):
            raise CtapError(PIN_AUTH_INVALID)
        if action == 4:
            self.check_pin(_aes(shared, request[6], decrypt=True))
        pin = _aes(shared, request[5], decrypt=True).rstrip(b"\0")
        if len(pin) < 4:
            raise CtapError(PIN_POLICY_VIOLATION)
        self.pin_hash, self.pin_token = sha256(pin)[:16], os.urandom(32)
        self.retries = 8
        self.save()
        return None

    def reset(self, _request, _entry):
        """Erase everything. As on a real key, only just after it is plugged in."""
        if time.monotonic() - self.plugged_in > 10:
            raise CtapError(NOT_ALLOWED)
        self.touch()
        self.credentials, self.pin_hash, self.retries = [], None, 8
        self.pin_token = os.urandom(32)
        self.save()

    def check_pin(self, pin_hash):
        if self.pin_hash is None:
            raise CtapError(PIN_NOT_SET)
        if not self.retries:
            raise CtapError(PIN_BLOCKED)
        if not hmac.compare_digest(self.pin_hash, pin_hash):
            self.retries -= 1
            self.save()
            self.agreement = ec.generate_private_key(ec.SECP256R1())
            raise CtapError(PIN_INVALID)
        self.retries = 8
        self.save()


# -- CTAPHID --------------------------------------------------------------------

class HidTransport:
    """Reads and writes 64-byte reports with `receive(timeout)`, which returns
    None when nothing came, and `send(report)`. The key is touched after
    `touch_after` seconds, but not while `untouched()`; it gives up after
    `patience` seconds, as real keys do."""

    def __init__(self, receive, send, touch_after=0.0, untouched=lambda: False, patience=30):
        self.receive, self.send, self.touch_after = receive, send, touch_after
        self.untouched, self.patience = untouched, patience
        self.channels, self.channel, self.authenticator = 0, None, None

    def reply(self, channel, command, payload):
        head = struct.pack(">IBH", channel, command, len(payload))
        self.send((head + payload[:REPORT - 7]).ljust(REPORT, b"\0"))
        rest = payload[REPORT - 7:]
        for sequence, at in enumerate(range(0, len(rest), REPORT - 5)):
            self.send((struct.pack(">IB", channel, sequence)
                       + rest[at:at + REPORT - 5]).ljust(REPORT, b"\0"))

    def error(self, channel, code):
        self.reply(channel, ERROR, bytes([code]))

    def open_channel(self, channel, nonce):
        if channel == BROADCAST:
            self.channels += 1
            channel = self.channels
            self.reply(BROADCAST, INIT, nonce + struct.pack(">I", channel)
                       + bytes([2, 1, 0, 0, 0x04 | 0x08]))  # CBOR, no U2F
        else:
            self.reply(channel, INIT, nonce + struct.pack(">I", channel)
                       + bytes([2, 1, 0, 0, 0x04 | 0x08]))

    def touch(self):
        """Wait as a key does that blinks."""
        began = time.monotonic()
        while (waited := time.monotonic() - began) < self.touch_after or self.untouched():
            if waited > self.patience:
                raise CtapError(ACTION_TIMEOUT)
            self.reply(self.channel, KEEPALIVE, b"\x02")
            report = self.receive(0.1)
            if report is None:
                continue
            channel, command, size = struct.unpack_from(">IBH", report)
            if command in (CANCEL, INIT) and channel == self.channel:
                raise CtapError(KEEPALIVE_CANCEL)
            if command == INIT:
                self.open_channel(channel, report[7:7 + size])
            elif command & 0x80:
                self.error(channel, 0x06)  # busy

    def message(self):
        """The next whole message: (channel, command, payload)."""
        report = self.receive(None)
        while True:
            if report is None:
                return None
            channel, command, size = struct.unpack_from(">IBH", report)
            if not command & 0x80:
                report = self.receive(None)
                continue
            payload, sequence = report[7:], 0
            while len(payload) < size:
                report = self.receive(0.5)
                if report is None or report[:5] != struct.pack(">IB", channel, sequence):
                    self.error(channel, 0x05 if report is None else 0x04)
                    break
                payload += report[5:]
                sequence += 1
            else:
                return channel, command, bytes(payload[:size])
            if report is None:
                report = self.receive(None)

    def serve_one(self):
        """Answer one message; False once the device is gone."""
        message = self.message()
        if message is None:
            return False
        channel, command, payload = message
        if command == INIT:
            self.open_channel(channel, payload)
        elif command == PING:
            self.reply(channel, PING, payload)
        elif command == CBOR:
            self.channel = channel
            self.reply(channel, CBOR, self.authenticator.handle(payload))
        elif command != CANCEL:
            self.error(channel, 0x01)
        return True


# -- /dev/uhid ------------------------------------------------------------------

DESCRIPTOR = bytes.fromhex("06d0f10901a1010920150026ff007508954081020921150026ff00750895409102c0")
UHID_DESTROY, UHID_OUTPUT, UHID_GET_REPORT, UHID_GET_REPORT_REPLY = 1, 6, 9, 10
UHID_CREATE2, UHID_INPUT2, UHID_SET_REPORT, UHID_SET_REPORT_REPLY = 11, 12, 13, 14
EVENT = 4 + 128 + 64 + 64 + 2 + 2 + 4 * 4 + 4096
BUS_USB = 3


class UhidDevice:
    """The HID device. It goes away with the process."""

    def __init__(self, name="Tuna test security key", serial=None):
        self.serial = serial or f"tuna-key-{os.getpid()}"
        self.fd = os.open("/dev/uhid", os.O_RDWR | os.O_CLOEXEC)
        event = struct.pack("<I128s64s64sHHIIII", UHID_CREATE2, name.encode(), b"tuna-test-key",
                            self.serial.encode(), len(DESCRIPTOR), BUS_USB, 0x1209, 0xF1D0, 1, 0)
        self.write(event + DESCRIPTOR)

    def write(self, event):
        os.write(self.fd, event)

    def hidraw(self, timeout=10):
        """The /dev/hidraw* path of this key."""
        end = time.monotonic() + timeout
        while time.monotonic() < end:
            for entry in sorted(os.listdir("/sys/class/hidraw")) \
                    if os.path.isdir("/sys/class/hidraw") else []:
                with open(f"/sys/class/hidraw/{entry}/device/uevent") as file:
                    if f"HID_UNIQ={self.serial}\n" in file.read() and \
                            os.path.exists(f"/dev/{entry}"):
                        return f"/dev/{entry}"
            time.sleep(0.05)
        raise TimeoutError("the kernel made no hidraw device for the key")

    def receive(self, timeout):
        end = None if timeout is None else time.monotonic() + timeout
        while True:
            left = None if end is None else max(0, end - time.monotonic())
            if not select.select([self.fd], [], [], left)[0]:
                return None
            event = os.read(self.fd, EVENT)
            kind, = struct.unpack_from("<I", event)
            if kind == UHID_OUTPUT:
                size, = struct.unpack_from("<H", event, 4 + 4096)
                report = event[4:4 + size]
                # hidraw puts the report number first, which is 0 here.
                return report[1:REPORT + 1] if size == REPORT + 1 else report
            if kind in (UHID_GET_REPORT, UHID_SET_REPORT):
                number, = struct.unpack_from("<I", event, 4)
                answer = UHID_GET_REPORT_REPLY if kind == UHID_GET_REPORT else UHID_SET_REPORT_REPLY
                self.write(struct.pack("<IIHH", answer, number, 5, 0))  # EIO

    def send(self, report):
        self.write(struct.pack("<IH", UHID_INPUT2, len(report)) + report)

    def close(self):
        self.write(struct.pack("<I", UHID_DESTROY))
        os.close(self.fd)


def die_with_parent():
    """End this process when the one that started it ends."""
    ctypes.CDLL(None).prctl(1, 15)
