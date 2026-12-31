#!/usr/bin/env python3
"""Actual session-bus contract receipts; native VM case has no fake backlight."""
import argparse
import json
import os
import stat
from pathlib import Path
import time
import xml.etree.ElementTree as ET
from gi.repository import Gio, GLib

NAME='org.gnome.Shell.Brightness'
PATH='/org/gnome/Shell/Brightness'

def call(bus,dest,path,interface,method,args=None,timeout=5000):
    return bus.call_sync(dest,path,interface,method,args,None,Gio.DBusCallFlags.NONE,timeout,None)

def schema(xml):
    if len(xml.encode())>65536:raise RuntimeError('introspection exceeds bound')
    interfaces=[x for x in ET.fromstring(xml).findall('interface') if x.get('name')==NAME]
    if len(interfaces)!=1:raise RuntimeError('actual brightness interface missing/duplicated')
    interface=interfaces[0]
    methods={m.get('name'):[(a.get('type'),a.get('direction','in')) for a in m.findall('arg')] for m in interface.findall('method')}
    if len(interface.findall('method'))!=2 or methods!={'SetDimming':[('b','in')],'SetAutoBrightnessTarget':[('d','in')]}:raise RuntimeError('brightness method signature mismatch')
    if [(p.get('name'),p.get('type'),p.get('access')) for p in interface.findall('property')]!=[('HasBrightnessControl','b','read')]:raise RuntimeError('brightness property mismatch')
    if [(s.get('name'),len(s.findall('arg'))) for s in interface.findall('signal')]!=[('BrightnessChanged',0)]:raise RuntimeError('brightness signal mismatch')

def process(pid,expected_executable):
    if pid<=0:raise RuntimeError('invalid process ID')
    path=Path(f'/proc/{pid}')
    uid=path.stat().st_uid
    executable=os.readlink(path/'exe')
    if uid==0 or uid!=os.getuid() or executable!=expected_executable:raise RuntimeError('process UID or exact executable mismatch')
    with (path/'stat').open('rb') as stream:raw=stream.read(4097)
    if len(raw)>4096:raise RuntimeError('process stat exceeds bound')
    fields=raw.rsplit(b')',1)[1].split()
    return dict(pid=pid,uid=uid,start_ticks=int(fields[19]),executable=executable,parent_pid=int(fields[1]))

def principal(bus,expected_executable,expected=None):
    db='org.freedesktop.DBus';path='/org/freedesktop/DBus'
    owner=call(bus,db,path,db,'GetNameOwner',GLib.Variant('(s)',(NAME,))).unpack()[0]
    shell=call(bus,db,path,db,'GetNameOwner',GLib.Variant('(s)',('org.gnome.Shell',))).unpack()[0]
    if owner!=shell or not owner.startswith(':'):raise RuntimeError('brightness and original shell unique owners differ')
    pid=call(bus,db,path,db,'GetConnectionUnixProcessID',GLib.Variant('(s)',(owner,))).unpack()[0]
    uid=call(bus,db,path,db,'GetConnectionUnixUser',GLib.Variant('(s)',(owner,))).unpack()[0]
    original=process(pid,expected_executable)
    if uid==0 or uid!=original['uid']:raise RuntimeError('shell bus and process credentials differ')
    parent=original['parent_pid']
    parent_exe=os.readlink(f'/proc/{parent}/exe')
    if Path(parent_exe).name!='tuna-compositor':raise RuntimeError('shell is not original compositor child')
    compositor=process(parent,parent_exe)
    result=dict(owner=owner,**original,compositor=compositor)
    if expected and any(result.get(key)!=value for key,value in expected.items()):raise RuntimeError('original native lifecycle principal mismatch')
    return result

def available(bus,owner):
    value=call(bus,owner,PATH,'org.freedesktop.DBus.Properties','Get',GLib.Variant('(ss)',(NAME,'HasBrightnessControl'))).unpack()[0]
    if type(value)is not bool:raise RuntimeError('capability is not boolean')
    return value

def scalar(path):
    fd=os.open(path,os.O_RDONLY|os.O_NONBLOCK|os.O_NOFOLLOW|os.O_CLOEXEC)
    try:
        before=os.fstat(fd)
        if not stat.S_ISREG(before.st_mode):raise RuntimeError('scalar is not regular')
        raw=os.read(fd,65)
        after=os.stat(path,follow_symlinks=False)
        if (before.st_dev,before.st_ino)!=(after.st_dev,after.st_ino) or not stat.S_ISREG(after.st_mode):raise RuntimeError('scalar identity changed')
        if len(raw)>64:raise RuntimeError('scalar exceeds bound')
        value=int(raw)
        if value<0 or value>4294967295:raise RuntimeError('scalar outside u32 range')
        return value
    finally:os.close(fd)

def retain(path,result):
    raw=json.dumps(result,indent=2).encode()
    if len(raw)>1048576:raise RuntimeError('receipt exceeds bound')
    fd=os.open(path,os.O_WRONLY|os.O_CREAT|os.O_EXCL|os.O_NOFOLLOW|os.O_CLOEXEC,0o600)
    try:
        before=os.fstat(fd)
        if not stat.S_ISREG(before.st_mode) or before.st_uid!=os.getuid():raise RuntimeError('receipt ownership/type mismatch')
        with os.fdopen(fd,'wb',closefd=False) as stream:stream.write(raw);stream.flush()
        after=os.stat(path,follow_symlinks=False)
        if (before.st_dev,before.st_ino)!=(after.st_dev,after.st_ino) or after.st_size!=len(raw):raise RuntimeError('receipt identity/size changed')
    finally:os.close(fd)

def backlight_type(path):
    fd=os.open(path,os.O_RDONLY|os.O_NONBLOCK|os.O_NOFOLLOW|os.O_CLOEXEC)
    try:
        before=os.fstat(fd)
        if not stat.S_ISREG(before.st_mode):raise RuntimeError('backlight type is nonregular')
        raw=os.read(fd,17);after=os.stat(path,follow_symlinks=False)
        if len(raw)>16 or not stat.S_ISREG(after.st_mode) or (before.st_dev,before.st_ino)!=(after.st_dev,after.st_ino):raise RuntimeError('backlight type identity/bound mismatch')
        kind=raw.decode().strip()
        if kind not in ('raw','firmware','platform'):raise RuntimeError('unknown backlight type')
        return kind
    finally:os.close(fd)

def floor(maximum,kind):
    if kind not in ('raw','firmware','platform') or maximum<=0:raise RuntimeError('invalid real backlight type/range')
    return 0 if kind=='raw' and maximum<99 else max(1,maximum//100)

def controlled_manifest(path):
    fd=os.open(path,os.O_RDONLY|os.O_NONBLOCK|os.O_NOFOLLOW|os.O_CLOEXEC)
    try:
        before=os.fstat(fd)
        if not stat.S_ISREG(before.st_mode) or before.st_uid!=os.getuid():raise RuntimeError('controlled manifest owner/type mismatch')
        raw=os.read(fd,65537);after=os.stat(path,follow_symlinks=False)
        if len(raw)>65536 or not stat.S_ISREG(after.st_mode) or (before.st_dev,before.st_ino)!=(after.st_dev,after.st_ino):raise RuntimeError('controlled manifest identity/bound mismatch')
        outputs=json.loads(raw)
        if not isinstance(outputs,list) or len(outputs)>64:raise RuntimeError('controlled manifest count/type mismatch')
        for output in outputs:
            if not isinstance(output,dict) or set(output)!={'name','drm_device','connector_id','connector_sysfs','connector_device','connector_inode'}:raise RuntimeError('controlled manifest schema mismatch')
            if output['drm_device']!=0 or not isinstance(output['name'],str) or len(output['name'])>512 or not isinstance(output['connector_sysfs'],str) or len(output['connector_sysfs'])>512:raise RuntimeError('controlled manifest field bounds/source mismatch')
        return outputs
    finally:os.close(fd)

def overridden_backlight_environment():
    return any(key in os.environ for key in ('TUNA_BACKLIGHT_ROOT','TUNA_BACKLIGHT_TEST_CONNECTORS'))

def signal_receipt(signals,overflow):
    if len(signals)>=512:overflow[0]=True
    else:signals.append(time.monotonic_ns())

def drain(context,deadline,budget):
    while context.pending():
        if budget[0]<=0 or time.monotonic()>=deadline:raise RuntimeError('bounded signal dispatch exhausted')
        context.iteration(False);budget[0]-=1

def idle_restore_call(invoke, verify, attempts):
    """Retry only a side-effect-free busy refusal at the post-settings boundary.

    Sysfs readback can precede the owned logind completion callback. Each
    rejected admission is retained and paced by up to 50ms within the existing
    five-second deadline; one accepted call ends the loop. The same deadline
    gates principal/signal verification and bounds each admission call.
    """
    deadline=time.monotonic()+5
    for index in range(100):
        if time.monotonic()>=deadline:break
        verify(deadline)
        remaining=deadline-time.monotonic()
        if remaining<=0:break
        receipt=dict(attempt=index+1,started_ns=time.monotonic_ns())
        attempts.append(receipt)
        try:
            value=invoke(max(1,int(remaining*1000)))
        except GLib.Error as error:
            remote=Gio.DBusError.get_remote_error(error)
            receipt.update(error=remote,ended_ns=time.monotonic_ns())
            # Failed is shared with genuine hardware errors: require the exact
            # service message as well, never a substring or a generic failure.
            if (remote!='org.gnome.Shell.Brightness.Error.Failed' or
                    error.message!='GDBus.Error:org.gnome.Shell.Brightness.Error.Failed: brightness update already pending'):
                raise
            receipt['busy_refused']=True
            remaining=deadline-time.monotonic()
            if remaining>0:time.sleep(min(0.05,remaining))
            continue
        receipt.update(error=None,ended_ns=time.monotonic_ns())
        if time.monotonic()>deadline:raise RuntimeError('idle restore completion deadline exceeded')
        verify(deadline)
        if time.monotonic()>deadline:raise RuntimeError('idle restore verification deadline exceeded')
        return value
    raise RuntimeError('idle restore busy admission did not complete within bounds')

def main():
    parser=argparse.ArgumentParser();parser.add_argument('--out',required=True);parser.add_argument('--controlled-root');parser.add_argument('--device');parser.add_argument('--other-device');parser.add_argument('--shell-executable',required=True);parser.add_argument('--shell-pid',type=int);parser.add_argument('--shell-start',type=int);parser.add_argument('--compositor-pid',type=int);parser.add_argument('--compositor-start',type=int);parser.add_argument('--session-id')
    args=parser.parse_args();bus=Gio.bus_get_sync(Gio.BusType.SESSION,None)
    identity=principal(bus,args.shell_executable)
    if not args.controlled_root:
        if not args.session_id or identity['pid']!=args.shell_pid or identity['start_ticks']!=args.shell_start or identity['compositor']['pid']!=args.compositor_pid or identity['compositor']['start_ticks']!=args.compositor_start:raise RuntimeError('native original session/process inventory mismatch')
    receipts=[];signals=[];signal_overflow=[False]
    owner=identity['owner']
    subscription=bus.signal_subscribe(identity['owner'],NAME,'BrightnessChanged',PATH,None,Gio.DBusSignalFlags.NONE,lambda *args:signal_receipt(signals,signal_overflow))
    text=call(bus,owner,PATH,'org.freedesktop.DBus.Introspectable','Introspect').unpack()[0];schema(text)
    root=Path(args.controlled_root) if args.controlled_root else Path('/sys/class/backlight')
    if not args.controlled_root and overridden_backlight_environment():raise RuntimeError('native proof cannot accept overridden backlight')
    entries=[]
    if root.exists():
        for index,entry in enumerate(root.iterdir()):
            if index>=64:raise RuntimeError('actual backlight inventory exceeds bound')
            entries.append(dict(name=entry.name,path=str(entry.resolve())))
    def request(method,value,expected_failure=False,after_idle_restore=False):
        if signal_overflow[0]:raise RuntimeError('original signal receipt overflow')
        before=available(bus,owner);stamp=time.monotonic_ns();failed=None;signal_before=len(signals)
        receipt=dict(method=method,value='NaN' if isinstance(value,float) and value!=value else value,
                     before_capability=before,started_ns=stamp,user_signals_before=signal_before)
        receipts.append(receipt)
        def invoke(timeout):
            return call(bus,owner,PATH,NAME,method,GLib.Variant('(b)' if method=='SetDimming' else '(d)',(value,)),timeout)
        try:
            if after_idle_restore:
                if not args.controlled_root or method!='SetDimming' or value is not False or expected_failure:
                    raise RuntimeError('invalid idle restore retry boundary')
                budget=[100]
                def verify(deadline):
                    drain(GLib.MainContext.default(),deadline,budget)
                    if signal_overflow[0] or len(signals)!=signal_before:raise RuntimeError('idle restore emitted a user signal')
                    if principal(bus,args.shell_executable)!=identity:raise RuntimeError('original shell principal changed')
                idle_restore_call(invoke,verify,receipt.setdefault('admission_attempts',[]))
            else:invoke(5000)
        except GLib.Error as error:
            failed=Gio.DBusError.get_remote_error(error) or f'{error.domain}:{error.code}'
            receipt['error_detail']=str(error)[:512]
        receipt.update(error=failed,call_ended_ns=time.monotonic_ns(),expected_failure=expected_failure)
        if bool(failed)!=expected_failure:raise RuntimeError(f'{method}: expected_failure={expected_failure}, actual={failed}')
        context=GLib.MainContext.default()
        until=time.monotonic()+0.15;budget=[100]
        while time.monotonic()<until:
            drain(context,until,budget)
            time.sleep(0.005)
        if signal_overflow[0]:raise RuntimeError('original signal receipt overflow')
        if len(signals)!=signal_before:raise RuntimeError('policy/reset/refusal incorrectly emitted a user BrightnessChanged signal')
        if principal(bus,args.shell_executable)!=identity:raise RuntimeError('original shell principal changed')
        receipt.update(after_capability=available(bus,owner),ended_ns=time.monotonic_ns(),user_signals_after=len(signals))
    result=dict(principal=identity,session_id=args.session_id,native=not bool(args.controlled_root),backlight_root=str(root),backlights=entries,observations=receipts,
                limitation='Actual interface and unsupported-hardware VM proof only; controlled sysfs/logind policy receipts are synthetic, not physical hardware qualification.')
    primary=None;settings_restore=None
    try:
        if not args.controlled_root:
            if entries or available(bus,owner):raise RuntimeError('unsupported-VM fixture requires actual no-backlight inventory and false capability')
            request('SetDimming',False);request('SetAutoBrightnessTarget',-1.0)
            request('SetDimming',True,True);request('SetAutoBrightnessTarget',0.8,True)
            request('SetAutoBrightnessTarget',float('nan'),True)
        else:
            if not args.device or not available(bus,owner):raise RuntimeError('controlled associated backlight missing')
            device=root/args.device
            def read(name):return scalar(device/name)
            maximum=read('max_brightness');kind=backlight_type(device/'type');minimum=floor(maximum,kind)
            manifest=controlled_manifest(os.environ['TUNA_BACKLIGHT_TEST_CONNECTORS'])
            parent=(device/'device').resolve();metadata=parent.stat()
            matching=[m for m in manifest if m['connector_sysfs']==str(parent) and (m['connector_device'],m['connector_inode'])==(metadata.st_dev,metadata.st_ino) and m['connector_id']==scalar(parent/'connector_id')]
            if len(matching)!=1:raise RuntimeError('controlled actual associated authority mismatch')
            result['controlled_authority']=manifest
            baseline=read('brightness');relative=(baseline-minimum)/(maximum-minimum)
            def observe(expected):
                actual=read('brightness');receipts[-1]['actual_brightness']=actual;receipts[-1]['expected_brightness']=expected
                if actual!=expected:raise RuntimeError(f'actual brightness={actual}, expected={expected}')
            other_dev=None;other_read=None;other_base=None;other_rel=None;other_abs=None
            if args.other_device:
                other_dev=root/args.other_device
                other_parent=(other_dev/'device').resolve();other_meta=other_parent.stat()
                other_match=[m for m in manifest if m['connector_sysfs']==str(other_parent) and (m['connector_device'],m['connector_inode'])==(other_meta.st_dev,other_meta.st_ino) and m['connector_id']==scalar(other_parent/'connector_id')]
                if len(other_match)!=1:raise RuntimeError('controlled other output authority mismatch')
                other_read=lambda name:scalar(other_dev/name)
                other_max=other_read('max_brightness');other_kind=backlight_type(other_dev/'type');other_min=floor(other_max,other_kind)
                other_base=other_read('brightness');other_rel=(other_base-other_min)/(other_max-other_min)
                other_abs=lambda lvl:other_min+int((other_max-other_min)*max(0,min(1,lvl))+0.5)
            def wait_for(expected,other_expected=None):
                deadline=time.monotonic()+5
                while (read('brightness')!=expected or (other_expected is not None and other_read('brightness')!=other_expected)) and time.monotonic()<deadline:time.sleep(0.02)
                actual=read('brightness')
                if actual!=expected:raise RuntimeError(f'actual brightness={actual}, expected={expected}')
                if other_expected is not None and other_read('brightness')!=other_expected:raise RuntimeError(f'actual other brightness={other_read("brightness")}, expected={other_expected}')
            def observe_other(expected):
                # The primary may sit at its floor, where every policy reads
                # the same; the other output shows the transition itself.
                if not other_read:return
                deadline=time.monotonic()+5
                while other_read('brightness')!=expected and time.monotonic()<deadline:time.sleep(0.02)
                actual=other_read('brightness');receipts[-1].update(actual_other_brightness=actual,expected_other_brightness=expected)
                if actual!=expected:raise RuntimeError(f'actual other brightness={actual}, expected={expected}')
            # Source policy's ordinary installed idle setting, not an invented target.
            settings=Gio.Settings.new('org.gnome.settings-daemon.plugins.power');idle=settings.get_int('idle-brightness')/100
            absolute=lambda level:minimum+int((maximum-minimum)*max(0,min(1,level))+0.5)
            request('SetDimming',True);observe(absolute(min(idle,relative)))
            observe_other(other_abs(min(idle,other_rel)) if other_abs else None)
            saved_idle=settings.get_int('idle-brightness');settings_restore=(settings,saved_idle)
            changed_idle=20 if saved_idle!=20 else 40
            if not settings.set_int('idle-brightness',changed_idle):raise RuntimeError('live idle setting refused')
            Gio.Settings.sync()
            expected=absolute(min(changed_idle/100,relative));expected_other=other_abs(min(changed_idle/100,other_rel)) if other_abs else None
            wait_for(expected,expected_other)
            receipt=dict(setting='idle-brightness',before=saved_idle,after=changed_idle,actual_brightness=read('brightness'),expected_brightness=expected)
            if expected_other is not None:receipt.update(actual_other_brightness=other_read('brightness'),expected_other_brightness=expected_other)
            receipts.append(receipt)
            if not settings.set_int('idle-brightness',saved_idle):raise RuntimeError('live idle restore refused')
            Gio.Settings.sync()
            restore_expected=absolute(min(idle,relative));restore_other=other_abs(min(idle,other_rel)) if other_abs else None
            wait_for(restore_expected,restore_other)
            request('SetDimming',False,after_idle_restore=True);observe(baseline);observe_other(other_base)
            request('SetAutoBrightnessTarget',0.8);observe(absolute(0.8+relative-0.5))
            request('SetAutoBrightnessTarget',-1.0);observe(baseline)
            request('SetAutoBrightnessTarget',float('nan'),True);observe(baseline)
            # Simulate a modeset on the same owned connector: no new output
            # inventory or backlight notification announces its return.
            enabled=parent/'enabled';dimmed=absolute(min(idle,relative))
            other_dimmed=other_abs(min(idle,other_rel)) if other_abs else None
            for start_dimmed,changes in [(False,[True]),(True,[False]),(False,[True,False,True]),(True,[False])]:
                before=dimmed if start_dimmed else baseline
                enabled.write_text('disabled\n')
                try:
                    for value in changes:
                        request('SetDimming',value)
                        if receipts[-1]['after_capability']:raise RuntimeError('inactive connector advertised brightness control')
                        observe(before)
                finally:enabled.write_text('enabled\n')
                wait_for(dimmed if changes[-1] else baseline,other_dimmed if changes[-1] else other_base)
            status=parent/'status'
            status.write_text('disconnected\n')
            try:
                request('SetDimming',True,True)
                observe(baseline)
            finally:status.write_text('connected\n')
            if args.other_device:
                request('SetDimming',True);observe(absolute(min(idle,relative)))
                other_dimmed=other_abs(min(idle,other_rel))
                deadline=time.monotonic()+5
                while other_read('brightness')!=other_dimmed and time.monotonic()<deadline:time.sleep(0.02)
                if other_read('brightness')!=other_dimmed:raise RuntimeError(f'second output failed to dim: got {other_read("brightness")}, expected {other_dimmed}')
                ext_a=baseline-100 if baseline>minimum+150 else baseline+100
                (device/'brightness').write_text(f'{ext_a}\n')
                bus.call_sync(owner,'/org/gnome/Shell/Brightness','org.freedesktop.DBus.Properties','Get',GLib.Variant('(ss)',('org.gnome.Shell.Brightness','HasBrightnessControl')),None,Gio.DBusCallFlags.NONE,5000,None)
                deadline=time.monotonic()+5
                while other_read('brightness')!=other_base and time.monotonic()<deadline:time.sleep(0.02)
                receipts.append(dict(test='multi-output-dim-cancel',other_device=args.other_device,other_baseline=other_base,other_dimmed=other_dimmed,actual_restored=other_read('brightness'),expected_restored=other_base))
                if other_read('brightness')!=other_base:raise RuntimeError(f'second output was not restored after external change on first: got {other_read("brightness")}, expected {other_base}')
                (device/'brightness').write_text(f'{baseline}\n')
                request('SetDimming',False);observe(baseline)
            # Genuine session-bus error paths against the controlled logind fixture.
            # These are adapter tests, never evidence of physical hardware.
            mode=root/'.tuna-brightness-failure'
            for failure in ['deny','mismatch']:
                mode.write_text(failure)
                try:
                    request('SetDimming',True,True)
                    observe(baseline if failure=='deny' else absolute(min(idle,relative))+1)
                finally:mode.unlink()
                request('SetDimming',False);observe(baseline)
        result['pass']=True
    except Exception as error:
        primary=error;result['pass']=False;result['error']=str(error)
    finally:
        cleanup=[]
        if settings_restore:
            settings,saved_idle=settings_restore
            try:
                if not settings.set_int('idle-brightness',saved_idle):raise RuntimeError('original idle setting restoration refused')
                Gio.Settings.sync()
                if settings.get_int('idle-brightness')!=saved_idle:raise RuntimeError('original idle setting restoration failed')
            except Exception as error:cleanup.append(str(error))
        for method,value in [('SetDimming',False),('SetAutoBrightnessTarget',-1.0)]:
            try:request(method,value)
            except Exception as error:cleanup.append(str(error))
        try:
            result['principal_after']=principal(bus,args.shell_executable)
            if result['principal_after']!=identity:raise RuntimeError('original final shell/compositor principal changed')
        except Exception as error:cleanup.append(str(error))
        if signal_overflow[0]:cleanup.append('original signal receipt overflow')
        result['signal_receipts']=signals;result['signal_overflow']=signal_overflow[0]
        result['cleanup_errors']=cleanup
        bus.signal_unsubscribe(subscription)
        try:retain(args.out,result)
        except Exception as error:
            if primary:print('secondary receipt error: '+str(error),file=__import__('sys').stderr)
            else:raise
    if primary:raise primary
    if cleanup:raise RuntimeError('brightness proof reset failed: '+'; '.join(cleanup))
    print(json.dumps(result))

if __name__=='__main__':main()
