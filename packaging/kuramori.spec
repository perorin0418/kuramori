# packaging/build-rpm.sh から使う。実行ファイルは、先に cargo で作っておく。
%global debug_package %{nil}
%global __strip /bin/true
%{!?kuramori_version: %{error: packaging/build-rpm.sh から実行してください}}

Name:           kuramori
Version:        %{kuramori_version}
Release:        1
Summary:        NAS storage manager for mergerfs and SnapRAID with a web UI
License:        MIT
URL:            https://github.com/perorin0418/kuramori
ExclusiveArch:  aarch64 x86_64

BuildRequires:  systemd-rpm-macros
Requires:       systemd
Requires:       util-linux
Requires:       coreutils
Requires:       e2fsprogs
Requires:       iproute
Requires:       curl
# SELinux の拒否を調べる ausearch。
Requires:       audit
# snapraid・mergerfs・xfsprogs・smartmontools・gdisk は、画面で了承を得てから、アプリが入れる。

%description
kuramori combines USB HDDs of different sizes into one folder with mergerfs,
and protects them from a single disk failure with SnapRAID.
You can build, operate and recover the NAS from a web browser.

%install
install -Dpm 0755 %{kuramori_binary} %{buildroot}%{_bindir}/kuramori
install -Dpm 0644 -t %{buildroot}%{_unitdir} %{kuramori_source}/packaging/systemd/*
install -Dpm 0644 %{kuramori_source}/packaging/firewalld/kuramori.xml %{buildroot}%{_prefix}/lib/firewalld/services/kuramori.xml
install -Dpm 0644 %{kuramori_source}/packaging/tmpfiles/kuramori.conf %{buildroot}%{_tmpfilesdir}/kuramori.conf
install -Dpm 0644 -t %{buildroot}%{_licensedir}/kuramori %{kuramori_source}/LICENSE %{kuramori_licenses}
install -dm 0755 %{buildroot}%{_sysconfdir}/kuramori
install -dm 0700 %{buildroot}%{_sharedstatedir}/kuramori

%post
%systemd_post kuramori.service kuramori-sync.timer kuramori-scrub.timer kuramori-purge.timer
%tmpfiles_create_package kuramori %{kuramori_source}/packaging/tmpfiles/kuramori.conf
# 新しく入れたときだけ許可する。更新では、人が変えた設定を戻さない。
# いま有効な設定には、この番号だけを加える。reload すると、ほかの一時的な許可が消える。
if [ $1 -eq 1 ]; then
    if firewall-cmd --state >/dev/null 2>&1; then
        firewall-cmd --quiet --permanent --add-service=kuramori 2>/dev/null ||
            firewall-offline-cmd --quiet --add-service=kuramori || :
        firewall-cmd --quiet --add-port=8470/tcp || :
    elif command -v firewall-offline-cmd >/dev/null 2>&1; then
        firewall-offline-cmd --quiet --add-service=kuramori || :
    fi
fi

%preun
%systemd_preun kuramori.service kuramori-sync.timer kuramori-scrub.timer kuramori-purge.timer
if [ $1 -eq 0 ]; then
    if firewall-cmd --state >/dev/null 2>&1; then
        firewall-cmd --quiet --permanent --remove-service=kuramori || :
        firewall-cmd --quiet --remove-port=8470/tcp || :
    elif command -v firewall-offline-cmd >/dev/null 2>&1; then
        firewall-offline-cmd --quiet --remove-service=kuramori || :
    fi
fi

%postun
%systemd_postun_with_restart kuramori.service
# 動いている sync と scrub は止めない。新しい実行ファイルは、次の回から使われる。
%systemd_postun kuramori-sync.service kuramori-scrub.service kuramori-purge.service

%files
%license %{_licensedir}/kuramori
%{_bindir}/kuramori
%{_unitdir}/kuramori.service
%{_unitdir}/kuramori-sync.service
%{_unitdir}/kuramori-sync.timer
%{_unitdir}/kuramori-scrub.service
%{_unitdir}/kuramori-scrub.timer
%{_unitdir}/kuramori-purge.service
%{_unitdir}/kuramori-purge.timer
%{_prefix}/lib/firewalld/services/kuramori.xml
%{_tmpfilesdir}/kuramori.conf
# 中のファイルはアプリが作る。RPM は持たないので、更新でも削除でも残る。
%dir %{_sysconfdir}/kuramori
%dir %attr(0700, root, root) %{_sharedstatedir}/kuramori
