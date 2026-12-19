#!/usr/bin/env python3
"""Guest side of scripts/tuna-corral-accounts-journey.

Runs in the VM as the test user, on the session bus of the logged-in Tuna
session, and talks to goa-daemon the way an app does: org.gnome.OnlineAccounts
over D-Bus (GoaClient). Prints one JSON object. Tokens leave the guest only
so that the host can test them against the server; the host keeps hashes.

  goa_matrix_guest.py list                  Matrix accounts and their properties
  goa_matrix_guest.py token ID              OAuth2Based.GetAccessToken
  goa_matrix_guest.py expire ID             set the stored access token's expiry
                                            to the past (keyring), as time would
  goa_matrix_guest.py ensure ID             Account.EnsureCredentials
  goa_matrix_guest.py stored ID             the stored tokens and the client id
  goa_matrix_guest.py remove ID             Account.Remove
"""
import json
import sys
import time

import gi
gi.require_version('Goa', '1.0')
gi.require_version('Secret', '1')
from gi.repository import GLib, Goa, Secret  # noqa: E402

SCHEMA = Secret.Schema.new('org.gnome.OnlineAccounts', Secret.SchemaFlags.DONT_MATCH_NAME,
                           {'goa-identity': Secret.SchemaAttributeType.STRING})
MATRIX_PROPS = ('UserId', 'HomeserverUrl', 'DeviceId', 'AccountManagementUrl')


def client():
    return Goa.Client.new_sync(None)


def matrix_objects(c):
    return [o for o in c.get_accounts() if o.get_account().props.provider_type == 'matrix']


def find(c, account_id):
    for o in c.get_accounts():
        if o.get_account().props.id == account_id:
            return o
    raise SystemExit(json.dumps({'error': f'no account {account_id}'}))


def describe(o):
    a = o.get_account()
    proxy = o.get_interface('org.gnome.OnlineAccounts.Matrix')
    matrix = None
    if proxy is not None:
        matrix = {}
        for p in MATRIX_PROPS:
            v = proxy.get_cached_property(p)
            matrix[p] = v.unpack() if v is not None else None
    return {
        'id': a.props.id,
        'provider_type': a.props.provider_type,
        'provider_name': a.props.provider_name,
        'identity': a.props.identity,
        'presentation_identity': a.props.presentation_identity,
        'attention_needed': a.props.attention_needed,
        'chat_disabled': a.props.chat_disabled,
        'interfaces': sorted(i.get_info().name for i in o.get_interfaces()),
        'matrix': matrix,
    }


def keyring_item(account_id):
    """goa-daemon keys the item "<provider>:gen<N>:<account id>", N being the
    provider's credentials generation."""
    for gen in range(0, 32):
        identity = f'matrix:gen{gen}:{account_id}'
        items = Secret.password_search_sync(SCHEMA, {'goa-identity': identity},
                                            Secret.SearchFlags.UNLOCK | Secret.SearchFlags.LOAD_SECRETS, None)
        if items:
            return identity, items[0]
    return None, None


def main():
    op = sys.argv[1]
    c = client()
    if op == 'list':
        print(json.dumps({'accounts': [describe(o) for o in matrix_objects(c)]}))
        return
    o = find(c, sys.argv[2])
    if op == 'token':
        token, expires_in = o.get_oauth2_based().call_get_access_token_sync(None)
        print(json.dumps({'access_token': token, 'expires_in': expires_in}))
    elif op == 'expire':
        identity, item = keyring_item(o.get_account().props.id)
        if item is None:
            raise SystemExit(json.dumps({'error': 'no keyring item for the account'}))
        creds = GLib.Variant.parse(None, item.get_secret().get_text(), None, None)
        d = dict(creds.unpack())
        before = d.get('access_token_expires_at')
        d['access_token_expires_at'] = int((time.time() - 60) * 1e6)
        variant = GLib.Variant('a{sv}', {k: (GLib.Variant('x', v) if k == 'access_token_expires_at'
                                             else GLib.Variant('s', v)) for k, v in d.items()})
        Secret.password_store_sync(SCHEMA, {'goa-identity': identity}, Secret.COLLECTION_DEFAULT,
                                   item.get_label(), variant.print_(True), None)
        print(json.dumps({'goa_identity': identity, 'keys': sorted(d),
                          'expires_at_before_us': before, 'expires_at_now_us': d['access_token_expires_at']}))
    elif op == 'ensure':
        result = o.get_account().call_ensure_credentials_sync(None)
        ok, expires_in = result if isinstance(result, tuple) else (True, result)
        print(json.dumps({'ok': bool(ok), 'expires_in': expires_in}))
    elif op == 'stored':
        # What goa-daemon keeps, for the host to replay: the refresh token
        # and the client it belongs to (accounts.conf).
        identity, item = keyring_item(o.get_account().props.id)
        creds = dict(GLib.Variant.parse(None, item.get_secret().get_text(), None, None).unpack())
        conf = GLib.KeyFile()
        conf.load_from_file(GLib.build_filenamev([GLib.get_user_config_dir(), 'goa-1.0', 'accounts.conf']),
                            GLib.KeyFileFlags.NONE)
        group = 'Account ' + o.get_account().props.id
        print(json.dumps({'refresh_token': creds.get('refresh_token'), 'access_token': creds.get('access_token'),
                          'client_id': conf.get_string(group, 'ClientId'),
                          'token_endpoint': conf.get_string(group, 'TokenEndpoint')}))
    elif op == 'remove':
        o.get_account().call_remove_sync(None)
        print(json.dumps({'removed': True}))
    else:
        raise SystemExit(f'unknown operation {op}')


if __name__ == '__main__':
    try:
        main()
    except GLib.Error as e:
        print(json.dumps({'error': e.message, 'domain': e.domain, 'code': e.code}))
        sys.exit(1)
