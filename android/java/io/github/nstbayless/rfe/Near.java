package io.github.nstbayless.rfe;

import android.Manifest;
import android.app.Activity;
import android.app.PendingIntent;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.hardware.usb.UsbAccessory;
import android.hardware.usb.UsbConstants;
import android.hardware.usb.UsbDevice;
import android.hardware.usb.UsbDeviceConnection;
import android.hardware.usb.UsbInterface;
import android.hardware.usb.UsbManager;
import android.net.ConnectivityManager;
import android.net.LinkProperties;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.net.NetworkRequest;
import android.net.RouteInfo;
import android.net.wifi.WifiManager;
import android.net.wifi.WifiNetworkSpecifier;
import android.net.wifi.p2p.WifiP2pConfig;
import android.net.wifi.p2p.WifiP2pDevice;
import android.net.wifi.p2p.WifiP2pInfo;
import android.net.wifi.p2p.WifiP2pManager;
import android.os.Build;
import android.os.Looper;
import android.os.ParcelFileDescriptor;
import android.os.PatternMatcher;
import android.os.SystemClock;
import android.system.ErrnoException;
import android.system.OsConstants;
import android.util.Base64;
import java.net.InetAddress;
import java.util.HashSet;
import java.util.Set;

/**
 * What rfe asks Android for, for connections without a network: Wi-Fi Direct and USB (src/netplay/near/android.rs, on threads
 * of its own). Nothing here waits: answers are words, "wait" if it is to ask again, or "!" and what is wrong.
 */
final class Near {
    static final int PERMISSION = 5893;
    private static final String ALLOW = "io.github.nstbayless.rfe.USB";

    private final Activity activity;
    private String state = "wait";
    private boolean asked;

    private WifiP2pManager direct;
    /** Of the group that this device hosts or joins */
    private WifiP2pManager.Channel channel;
    /** For looking around, before there is a group */
    private WifiP2pManager.Channel seeker;
    /** Hosts in sight, one in each line */
    private String peers = "";
    /** What this device is called there */
    private String called = "";
    private long sought, looked, began;
    /** This device joins a group, or is in it. */
    private boolean meets;
    /** Its connection has begun, so what Android says is about this group. */
    private boolean guest;
    private ConnectivityManager networks;
    private ConnectivityManager.NetworkCallback joining;
    private Network network;

    private UsbDeviceConnection cable;
    /** Whom the user was asked about: they are not asked twice. */
    private final Set<String> asking = new HashSet<>();

    Near(Activity activity) {
        this.activity = activity;
    }

    synchronized String ask(String[] what) {
        try {
            switch (what[0]) {
                case "permit": return permit();
                case "host": return host(what[1], what[2], what[3]);
                case "join": return join(what[1], what[2]);
                case "seek": return seek();
                case "name": return name();
                case "meet": return meet(what[1], what[2]);
                case "unseek": unseek(); return "";
                case "state": return state();
                case "lead": return lead(Integer.parseInt(what[1]));
                case "leave": leave(); return "";
                case "usb": return usb();
                case "unplug": unplug(); return "";
                default: return "!?";
            }
        } catch (RuntimeException e) {
            return "!" + e.getMessage();
        }
    }

    private synchronized void say(String now) {
        state = now;
    }

    /** Only hosts need one. */
    private String permit() {
        String needed = Build.VERSION.SDK_INT >= 33 ? Manifest.permission.NEARBY_WIFI_DEVICES : Manifest.permission.ACCESS_FINE_LOCATION;
        if (activity.checkSelfPermission(needed) == PackageManager.PERMISSION_GRANTED) {
            asked = false;
            return "yes";
        }
        if (asked)
            return state.equals("!permission") ? refused() : "wait";
        asked = true;
        state = "wait";
        String[] all = Build.VERSION.SDK_INT >= 33 ? new String[] {needed} : new String[] {needed, Manifest.permission.ACCESS_COARSE_LOCATION};
        activity.runOnUiThread(() -> activity.requestPermissions(all, PERMISSION));
        return "wait";
    }

    private String refused() {
        asked = false;
        return "!permission";
    }

    /** The user has answered. */
    synchronized void answered(boolean yes) {
        if (!yes)
            state = "!permission";
    }

    /** What is wrong with Wi-Fi Direct here; null: nothing */
    private String noDirect() {
        if (Build.VERSION.SDK_INT < 29)
            return "!old";
        direct = activity.getSystemService(WifiP2pManager.class);
        if (direct == null || !activity.getPackageManager().hasSystemFeature(PackageManager.FEATURE_WIFI_DIRECT))
            return "!none";
        if (!activity.getSystemService(WifiManager.class).isWifiEnabled())
            return "!off";
        return null;
    }

    private synchronized void cut() {
        if (channel != null)
            say("!ended");
        seeker = null;
    }

    private WifiP2pManager.Channel open() {
        return direct.initialize(activity, Looper.getMainLooper(), this::cut);
    }

    /** The hosts in sight: groups' owners. That they are rfe's is only seen when they are joined. */
    private String seek() {
        // Whoever looked may not know yet that one was chosen.
        if (channel != null || joining != null)
            return "";
        String wrong = noDirect();
        if (wrong != null)
            return wrong;
        if (seeker == null) {
            seeker = open();
            sought = 0;
            peers = "";
        }
        long now = SystemClock.elapsedRealtime();
        // Android stops of itself after a while.
        if (sought == 0 || now - sought > 20_000) {
            sought = now;
            direct.discoverPeers(seeker, new WifiP2pManager.ActionListener() {
                @Override public void onSuccess() {}
                @Override public void onFailure(int reason) { soon(); }
            });
        }
        direct.requestPeers(seeker, all -> {
            StringBuilder names = new StringBuilder();
            for (WifiP2pDevice one : all.getDeviceList()) {
                // Printers and screens have groups, too.
                String type = String.valueOf(one.primaryDeviceType);
                if (one.isGroupOwner() && one.deviceName != null && !type.startsWith("3-") && !type.startsWith("7-"))
                    names.append(one.deviceName.replace('\n', ' ')).append('\n');
            }
            seen(names.toString());
        });
        return peers;
    }

    private synchronized void soon() {
        sought = SystemClock.elapsedRealtime() - 17_000;
    }

    private synchronized void seen(String names) {
        peers = names;
    }

    private void unseek() {
        if (seeker == null)
            return;
        direct.stopPeerDiscovery(seeker, null);
        seeker.close();
        seeker = null;
    }

    /** What others see this device as. Android may only know it a moment after Wi-Fi Direct was turned on. "": it does not say. */
    private String name() {
        String wrong = noDirect();
        if (wrong != null)
            return wrong;
        long now = SystemClock.elapsedRealtime();
        if (seeker == null) {
            seeker = open();
            called = "";
            began = now;
        }
        if (called.isEmpty() && now - began < 3_000) {
            direct.requestDeviceInfo(seeker, own -> named(own == null ? null : own.deviceName));
            return "wait";
        }
        return called;
    }

    private synchronized void named(String name) {
        if (name != null)
            called = name;
    }

    /**
     * Joins the group of a host with Android. Unlike with `join`, it counts as a local network, which apps also reach while there
     * is a VPN that they may not go around, and the usual Wi-Fi stays connected if the device can do both.
     */
    private String meet(String name, String passphrase) {
        leave();
        String wrong = noDirect();
        if (wrong != null)
            return wrong;
        WifiP2pManager.Channel through = channel = seeker != null ? seeker : open();
        seeker = null;
        meets = true;
        began = SystemClock.elapsedRealtime();
        WifiP2pManager manager = direct;
        WifiP2pConfig config = new WifiP2pConfig.Builder().setNetworkName(name).setPassphrase(passphrase).enablePersistentMode(false).build();
        Runnable connect = () -> manager.connect(through, config, new WifiP2pManager.ActionListener() {
            @Override public void onSuccess() { begun(through); }
            @Override public void onFailure(int reason) { say("!nobody"); }
        });
        // A group that this device is still in is in the way.
        Runnable clear = () -> manager.removeGroup(through, new WifiP2pManager.ActionListener() {
            @Override public void onSuccess() { connect.run(); }
            @Override public void onFailure(int reason) { connect.run(); }
        });
        manager.stopPeerDiscovery(through, new WifiP2pManager.ActionListener() {
            @Override public void onSuccess() { clear.run(); }
            @Override public void onFailure(int reason) { clear.run(); }
        });
        return "wait";
    }

    private synchronized void begun(WifiP2pManager.Channel through) {
        guest = through == channel;
    }

    private String state() {
        long now = SystemClock.elapsedRealtime();
        if (guest && now - looked > 500) {
            looked = now;
            WifiP2pManager.Channel through = channel;
            direct.requestConnectionInfo(through, info -> heard(through, info));
        }
        if (meets && state.equals("wait") && now - began > 45_000)
            state = "!nobody";
        return state;
    }

    private synchronized void heard(WifiP2pManager.Channel through, WifiP2pInfo info) {
        if (through != channel || state.startsWith("!"))
            return;
        if (info != null && info.groupFormed && !info.isGroupOwner && info.groupOwnerAddress != null)
            state = "ready " + info.groupOwnerAddress.getHostAddress();
        else if (!state.equals("wait"))
            state = "!ended";
    }

    private String host(String name, String passphrase, String band) {
        leave();
        String wrong = noDirect();
        if (wrong != null)
            return wrong;
        channel = seeker != null ? seeker : open();
        seeker = null;
        WifiP2pConfig config = new WifiP2pConfig.Builder().setNetworkName(name).setPassphrase(passphrase).enablePersistentMode(false)
            .setGroupOperatingBand(band.equals("low") ? WifiP2pConfig.GROUP_OWNER_BAND_2GHZ : band.equals("high") ? WifiP2pConfig.GROUP_OWNER_BAND_5GHZ : WifiP2pConfig.GROUP_OWNER_BAND_AUTO)
            .build();
        WifiP2pManager manager = direct;
        WifiP2pManager.Channel through = channel;
        // One that an app left behind is in the way.
        Runnable create = () -> manager.createGroup(through, config, new WifiP2pManager.ActionListener() {
            @Override public void onSuccess() { say("ready"); }
            @Override public void onFailure(int reason) { say(reason == WifiP2pManager.P2P_UNSUPPORTED ? "!none" : "!host"); }
        });
        manager.removeGroup(through, new WifiP2pManager.ActionListener() {
            @Override public void onSuccess() { create.run(); }
            @Override public void onFailure(int reason) { create.run(); }
        });
        return "wait";
    }

    /** Android itself shows the networks that begin with this, and the user chooses one. */
    private String join(String prefix, String passphrase) {
        leave();
        unseek();
        if (Build.VERSION.SDK_INT < 29)
            return "!old";
        if (!activity.getSystemService(WifiManager.class).isWifiEnabled())
            return "!off";
        networks = activity.getSystemService(ConnectivityManager.class);
        WifiNetworkSpecifier which = new WifiNetworkSpecifier.Builder().setSsidPattern(new PatternMatcher(prefix, PatternMatcher.PATTERN_PREFIX)).setWpa2Passphrase(passphrase).build();
        NetworkRequest request = new NetworkRequest.Builder().addTransportType(NetworkCapabilities.TRANSPORT_WIFI)
            .removeCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET).setNetworkSpecifier(which).build();
        joining = new ConnectivityManager.NetworkCallback() {
            @Override public void onLinkPropertiesChanged(Network network, LinkProperties properties) {
                String host = hostOf(properties);
                if (host != null) {
                    joined(network);
                    say("ready " + host);
                }
            }
            @Override public void onUnavailable() { say("!nobody"); }
            @Override public void onLost(Network network) { say("!ended"); }
        };
        networks.requestNetwork(request, joining, 90_000);
        return "wait";
    }

    private synchronized void joined(Network which) {
        network = which;
    }

    /** This socket goes through the network that was joined; all others still go through the usual one. */
    private String lead(int socket) {
        // The host's do so by themselves.
        if (network == null)
            return "";
        try (ParcelFileDescriptor file = ParcelFileDescriptor.fromFd(socket)) {
            network.bindSocket(file.getFileDescriptor());
            return "";
        } catch (java.io.IOException e) {
            // Android does not let apps go around a VPN that does not allow it itself.
            boolean forbidden = String.valueOf(e.getMessage()).contains("EPERM") || e.getCause() instanceof ErrnoException && ((ErrnoException) e.getCause()).errno == OsConstants.EPERM;
            return forbidden ? "!vpn" : "!" + e.getMessage();
        }
    }

    private static String hostOf(LinkProperties properties) {
        if (Build.VERSION.SDK_INT >= 30 && properties.getDhcpServerAddress() != null)
            return properties.getDhcpServerAddress().getHostAddress();
        for (RouteInfo route : properties.getRoutes()) {
            InetAddress gateway = route.getGateway();
            if (gateway instanceof java.net.Inet4Address && !gateway.isAnyLocalAddress())
                return gateway.getHostAddress();
        }
        return null;
    }

    private void leave() {
        state = "wait";
        if (joining != null) {
            networks.unregisterNetworkCallback(joining);
            joining = null;
            network = null;
        }
        if (meets && channel != null)
            direct.cancelConnect(channel, null);
        meets = guest = false;
        if (channel != null) {
            direct.removeGroup(channel, null);
            channel.close();
            channel = null;
        }
    }

    /**
     * What is at the other end of a cable, once the user has allowed it: "accessory FD", if that made this device its
     * accessory, or "device FD DESCRIPTORS" of one that may become ours.
     */
    private String usb() {
        UsbManager usb = activity.getSystemService(UsbManager.class);
        if (usb == null)
            return "!none";
        UsbAccessory[] accessories = usb.getAccessoryList();
        if (accessories != null && "ReallyFriendlyEmulator".equals(accessories[0].getModel())) {
            if (!usb.hasPermission(accessories[0]))
                return allow("accessory") ? usbAsked(p -> usb.requestPermission(accessories[0], p)) : "wait";
            asking.clear();
            ParcelFileDescriptor file = usb.openAccessory(accessories[0]);
            return file == null ? "wait" : "accessory " + file.detachFd();
        }
        boolean any = false;
        for (UsbDevice device : usb.getDeviceList().values()) {
            if (!isAndroid(device))
                continue;
            any = true;
            if (!usb.hasPermission(device)) {
                if (allow(device.getDeviceName()))
                    return usbAsked(p -> usb.requestPermission(device, p));
                continue;
            }
            unplug();
            cable = usb.openDevice(device);
            if (cable != null)
                return "device " + cable.getFileDescriptor() + " " + Base64.encodeToString(cable.getRawDescriptors(), Base64.NO_WRAP);
        }
        if (!any && accessories == null)
            asking.clear();
        return "wait";
    }

    private boolean allow(String what) {
        return asking.add(what);
    }

    private interface Request {
        void send(PendingIntent answer);
    }

    private String usbAsked(Request request) {
        // Nobody listens for the answer: whether it is allowed is asked again anyway. Android fills in what it is about.
        int flags = Build.VERSION.SDK_INT >= 31 ? PendingIntent.FLAG_MUTABLE : 0;
        request.send(PendingIntent.getBroadcast(activity, 0, new Intent(ALLOW).setPackage(activity.getPackageName()), flags));
        return "wait";
    }

    /** As in usb.rs: only devices that offer files or adb are asked to be an accessory. */
    private static boolean isAndroid(UsbDevice device) {
        if (device.getVendorId() == 0x18D1 && device.getProductId() >= 0x2D00 && device.getProductId() <= 0x2D05)
            return true;
        for (int i = 0; i < device.getInterfaceCount(); i++) {
            UsbInterface one = device.getInterface(i);
            int kind = one.getInterfaceClass(), sub = one.getInterfaceSubclass(), protocol = one.getInterfaceProtocol();
            if (kind == UsbConstants.USB_CLASS_STILL_IMAGE && sub == 1 && protocol == 1 || kind == 0xFF && sub == 0x42 && protocol == 1
                || kind == 0xFF && sub == 0xFF && protocol == 0 && String.valueOf(one.getName()).contains("MTP"))
                return true;
        }
        return false;
    }

    private void unplug() {
        if (cable != null) {
            cable.close();
            cable = null;
        }
    }
}
