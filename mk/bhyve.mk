TAP?=tap0
net?=yes
cpus?=2
mem?=2G
BHYVEFW?=/usr/local/share/uefi-firmware
BHYVEFLAGS?=-DAHP
VMNAME?=Redox
log?=$(BUILD)/serial.log
tty?=
term?=alacritty --hold -e picocom -g $(log)

BHYVEFLAGS+=-c "$(cpus)" -m "$(mem)" \
	-s 0:0,hostbridge -s 1:0,lpc \
	-s "2:0,ahci-hd,$(BUILD)/harddrive.img" \
	-l "bootrom,$(BHYVEFW)/BHYVE_UEFI.fd,$(BUILD)/uefi_vars.fd"


ifeq ($(tty),yes)
	BHYVEFLAGS+=-l "com1,/dev/nmdm0A"
	tee=&
else
	BHYVEFLAGS+=-l "com1,stdio"
	tee=| tee $(log)
endif

ifeq ($(net),yes)
	BHYVEFLAGS+=-s "3:0,e1000,$(TAP)"
endif

# ifeq ($(gdb),yes)
# 	BHYVEFLAGS+=
# endif

bhyve: $(BUILD)/harddrive.img FORCE

	if [ ! -f $(BUILD)/uefi_vars.fd ]; \
	then \
		cp $(BHYVEFW)/BHYVE_UEFI_VARS.fd $(BUILD)/uefi_vars.fd; \
	fi

	if [ "$(tty)" = "yes" ]; then \
		$(term) /dev/nmdm0B & \
		sleep 1; \
	fi
	$(SUDO) bhyve $(BHYVEFLAGS) $(VMNAME) $(tee)

bhyve_create.%: FORCE
	$(MAKE) VMNAME=$* bhyve

bhyve_destroy.%: FORCE
	$(SUDO) bhyvectl --vm=$* --destroy

