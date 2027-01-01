AUTOTEST_VM?=qemu
AUTOTEST_FLAGS?=

test: build/$(ARCH)/auto-test/repo.tag
	$(MAKE) CONFIG_NAME=auto-test build/$(ARCH)/auto-test/harddrive.img
	$(MAKE) CONFIG_NAME=auto-test $(AUTOTEST_FLAGS) $(AUTOTEST_VM)
