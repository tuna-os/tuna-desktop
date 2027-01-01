#!/usr/bin/env python3
"""The software security key against python-fido2, Yubico's client library.

No /dev/uhid: the two talk over queues. scripts/tuna-passkeys-proof uses the
key as a device. Needs python3-cryptography and fido2 (PyPI, 2.x).
"""
import json
import os
import queue
import sys
import tempfile
import threading
import unittest
import urllib.request
import warnings
from importlib.machinery import SourceFileLoader
from pathlib import Path

from fido2.client import ClientError, DefaultClientDataCollector, Fido2Client, UserInteraction
from fido2.ctap import CtapError
from fido2.ctap2 import Ctap2
from fido2.ctap2.extensions import HmacSecretExtension
from fido2.ctap2.pin import ClientPin
from fido2.hid import CtapHidDevice
from fido2.hid.base import CtapHidConnection, HidDescriptor
from fido2.server import Fido2Server

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "lib"))
import tuna_security_key as key  # noqa: E402

warnings.filterwarnings("ignore", category=DeprecationWarning)
PROOF = SourceFileLoader(
    "passkeys_proof", str(Path(__file__).resolve().parents[1] / "tuna-passkeys-proof")).load_module()
ORIGIN = "https://example.org"


class Connection(CtapHidConnection):
    def __init__(self, to_key, from_key):
        self.to_key, self.from_key = to_key, from_key

    def read_packet(self):
        return self.from_key.get(timeout=5)

    def write_packet(self, data):
        self.to_key.put(bytes(data))

    def close(self):
        self.to_key.put(None)


class Person(UserInteraction):
    def __init__(self, pin):
        self.pin = pin

    def prompt_up(self):
        pass

    def request_pin(self, permissions, rp_id):
        return self.pin

    def request_uv(self, permissions, rp_id):
        return True


class SecurityKeyTests(unittest.TestCase):
    def plug_in(self, touch_after=0.0, untouched=lambda: False, patience=30, **options):
        to_key, from_key = queue.Queue(), queue.Queue()

        def receive(timeout):
            try:
                return to_key.get(timeout=timeout)
            except queue.Empty:
                return None

        self.log = []
        transport = key.HidTransport(receive, from_key.put, touch_after, untouched, patience)
        transport.authenticator = key.Authenticator(
            touch=transport.touch, log=self.log.append, **options)

        def serve():
            while transport.serve_one():
                pass

        threading.Thread(target=serve, daemon=True).start()
        connection = Connection(to_key, from_key)
        self.addCleanup(connection.close)
        device = CtapHidDevice(HidDescriptor("test", 0, 0, 64, 64, None, None), connection)
        self.transport = transport
        return device

    @staticmethod
    def client(device, pin=None, extensions=()):
        return Fido2Client(device, DefaultClientDataCollector(ORIGIN), Person(pin),
                           extensions=list(extensions))

    @staticmethod
    def server():
        return Fido2Server({"id": "example.org", "name": "Example"})

    def register(self, client, server, user=b"1", known=(), **options):
        options.setdefault("user_verification", "discouraged")
        request, state = server.register_begin(
            {"id": user, "name": user.decode(), "displayName": "Ada"}, list(known), **options)
        return server.register_complete(state, client.make_credential(request.public_key))

    def sign_in(self, client, server, known, allowed=None, **options):
        """The server checks the signature, the origin and the flags."""
        options.setdefault("user_verification", "discouraged")
        request, state = server.authenticate_begin(allowed, **options)
        answers = client.get_assertion(request.public_key)
        return server.authenticate_complete(state, known, answers.get_response(0))

    def test_registers_and_signs_in(self):
        client, server = self.client(self.plug_in()), self.server()
        made = self.register(client, server).credential_data
        self.assertEqual(self.sign_in(client, server, [made], [made]), made)
        self.assertIn(("get-assertion", "example.org", 0),
                      [(e["command"], e.get("rp"), e["status"]) for e in self.log])

    def test_a_resident_credential_needs_no_list(self):
        client, server = self.client(self.plug_in()), self.server()
        made = [self.register(client, server, user, resident_key_requirement="required")
                .credential_data for user in (b"1", b"2")]
        self.assertEqual(self.sign_in(client, server, made), made[1])

    def test_a_credential_that_is_not_resident_stays_unknown_without_a_list(self):
        client, server = self.client(self.plug_in()), self.server()
        made = self.register(client, server).credential_data
        with self.assertRaises(ClientError):
            self.sign_in(client, server, [made])

    def test_refuses_a_second_credential_and_another_site(self):
        device = self.plug_in()
        client, server = self.client(device), self.server()
        made = self.register(client, server).credential_data
        with self.assertRaises(ClientError) as raised:
            self.register(client, server, known=[made])
        self.assertEqual(raised.exception.code, ClientError.ERR.DEVICE_INELIGIBLE)
        with self.assertRaises(CtapError) as raised:
            Ctap2(device).get_assertion(
                "other.example", bytes(32), [{"type": "public-key", "id": made.credential_id}])
        self.assertEqual(raised.exception.code, CtapError.ERR.NO_CREDENTIALS)

    def test_the_pin_verifies_the_person(self):
        client, server = self.client(self.plug_in(pin="1234"), "1234"), self.server()
        made = self.register(client, server, user_verification="required")
        self.assertTrue(made.is_user_verified())
        self.sign_in(client, server, [made.credential_data], [made.credential_data],
                     user_verification="required")
        self.assertTrue(self.log[-1]["pin"])

    def test_a_wrong_pin_costs_a_try_and_registers_nothing(self):
        device = self.plug_in(pin="1234")
        with self.assertRaises(ClientError):
            self.register(self.client(device, "4321"), self.server())
        self.assertEqual(ClientPin(Ctap2(device)).get_pin_retries()[0], 7)
        self.assertEqual(self.transport.authenticator.credentials, [])

    def test_a_pin_can_be_set_and_changed(self):
        device = self.plug_in()
        ClientPin(Ctap2(device)).set_pin("1234")
        ClientPin(Ctap2(device)).change_pin("1234", "56789")
        self.register(self.client(device, "56789"), self.server(), user_verification="required")

    def test_hmac_secret_is_stable_for_a_salt(self):
        device = self.plug_in()
        client = self.client(device, extensions=[HmacSecretExtension(allow_hmac_secret=True)])
        server = self.server()
        made = self.register(client, server, extensions={"hmacCreateSecret": True}).credential_data

        def output(salt):
            request, _ = server.authenticate_begin(
                [made], user_verification="discouraged",
                extensions={"hmacGetSecret": {"salt1": salt}})
            return client.get_assertion(request.public_key).get_response(0) \
                .client_extension_results.hmac_get_secret.output1

        first = output(b"a" * 32)
        self.assertEqual(len(first), 32)
        self.assertEqual(output(b"a" * 32), first)
        self.assertNotEqual(output(b"b" * 32), first)

    def test_cancelling_ends_the_wait_for_a_touch(self):
        client, server = self.client(self.plug_in(touch_after=30)), self.server()
        request, _ = server.register_begin({"id": b"1", "name": "a", "displayName": "A"},
                                           user_verification="discouraged")
        cancel = threading.Event()
        threading.Timer(0.3, cancel.set).start()
        with self.assertRaises(ClientError) as raised:
            client.make_credential(request.public_key, event=cancel)
        self.assertEqual(raised.exception.code, ClientError.ERR.TIMEOUT)
        self.assertEqual(self.transport.authenticator.credentials, [])

    def test_an_untouched_key_gives_up_and_works_again_once_touched(self):
        away = [True]
        device = self.plug_in(untouched=lambda: away[0], patience=0.3)
        client, server = self.client(device), self.server()
        with self.assertRaises(ClientError):
            self.register(client, server)
        self.assertEqual(self.log[-1]["status"], CtapError.ERR.USER_ACTION_TIMEOUT)
        away[0] = False
        self.register(client, server)

    def test_the_pin_and_its_tries_survive_a_restart(self):
        with tempfile.TemporaryDirectory() as directory:
            store = os.path.join(directory, "key.json")
            ClientPin(Ctap2(self.plug_in(store=store))).set_pin("1234")
            with self.assertRaises(CtapError):
                ClientPin(Ctap2(self.plug_in(store=store))).get_pin_token("4321")
            device = self.plug_in(store=store)
            self.assertEqual(ClientPin(Ctap2(device)).get_pin_retries()[0], 7)
            self.register(self.client(device, "1234"), self.server(),
                          user_verification="required")

    def test_credentials_survive_a_restart_in_a_private_file(self):
        with tempfile.TemporaryDirectory() as directory:
            store = os.path.join(directory, "key.json")
            server = self.server()
            made = self.register(self.client(self.plug_in(store=store)), server).credential_data
            self.assertEqual(os.stat(store).st_mode & 0o777, 0o600)
            self.sign_in(self.client(self.plug_in(store=store)), server, [made], [made])

    def test_answers_nonsense_with_errors(self):
        device = self.plug_in()
        self.assertEqual(device.ping(bytes(range(256)) * 4), bytes(range(256)) * 4)
        for message, status in ((b"", 0x01), (b"\x7f", 0x01), (b"\x01\x5a", 0x12),
                                (b"\x01\xff", 0x12), (b"\x01\x80", 0x12), (b"\x01\xa0", 0x14)):
            self.assertEqual(device.call(0x10, message)[0], status, message)
        with self.assertRaises(CtapError):
            device.call(0x03, b"\0\x03\0\0\0")  # U2F


class TestSiteTests(unittest.TestCase):
    """The site of scripts/tuna-passkeys-proof, asked as its page asks it."""

    def setUp(self):
        self.site = PROOF.Site()
        self.addCleanup(self.site.server.server_close)
        self.addCleanup(self.site.server.shutdown)
        self.key = key.Authenticator()

    def post(self, path, **body):
        request = urllib.request.Request(
            self.site.origin + path, json.dumps({"place": "test", **body}).encode())
        with urllib.request.urlopen(request, timeout=5) as reply:
            return json.load(reply)

    def answer(self, step, origin=None):
        options = self.post("/options", step=step)["publicKey"]
        client_data = json.dumps({"type": f"webauthn.{step}", "challenge": options["challenge"],
                                  "origin": origin or self.site.origin}).encode()
        digest = key.sha256(client_data)
        if step == "create":
            made = self.key.make_credential(
                {1: digest, 2: options["rp"], 3: {"id": b"test"}, 4: options["pubKeyCredParams"]}, {})
            self.id = self.key.credentials[-1]["id"]
            fields = {"attestationObject": key.encode(
                {"fmt": made[1], "authData": made[2], "attStmt": made[3]})}
        else:
            made = self.key.get_assertion({1: "localhost", 2: digest, 3: [{"id": self.id}]}, {})
            fields = {"authenticatorData": made[2], "signature": made[3]}
        return self.post("/result", step=step, id=PROOF.encoded(self.id),
                         clientDataJSON=PROOF.encoded(client_data),
                         **{name: PROOF.encoded(data) for name, data in fields.items()})

    def test_accepts_the_right_answers(self):
        self.assertEqual(self.answer("create"), {"ok": True, "error": None})
        self.assertEqual(self.answer("get"), {"ok": True, "error": None})

    def test_refuses_another_origin_and_another_key(self):
        self.assertFalse(self.answer("create", "https://evil.example")["ok"])
        self.assertTrue(self.answer("create")["ok"])
        known = self.key.credentials[-1]["id"]
        self.key.make_credential({1: bytes(32), 2: {"id": "localhost"}, 3: {"id": b"x"},
                                  4: [{"alg": -7}]}, {})
        self.key.credentials[-1]["id"] = known
        self.key.credentials.pop(0)
        self.assertIn("refused by the site", self.answer("get")["error"])


if __name__ == "__main__":
    unittest.main()
