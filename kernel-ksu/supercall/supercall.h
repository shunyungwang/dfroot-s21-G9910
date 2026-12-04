#ifndef __KSU_H_SUPERCALL
#define __KSU_H_SUPERCALL

#include <linux/types.h>
#include <linux/uaccess.h>

// IOCTL handler types
typedef int (*ksu_ioctl_handler_t)(void __user *arg);
typedef bool (*ksu_perm_check_t)(void);

// IOCTL command mapping
struct ksu_ioctl_cmd_map {
    unsigned int cmd;
    const char *name;
    ksu_ioctl_handler_t handler;
    ksu_perm_check_t perm_check; // Permission check function
    bool allow_su_session; // Allowed from a scoped su-session driver fd
};

// Install KSU fd to current process
int ksu_install_fd(void);
/* UAPI 3: a scoped driver fd handed to ksud after the su exec; privileged
 * ioctls marked allow_su_session are accepted from it even for a non-root
 * uid, without granting a full root escape. */
int ksu_install_su_fd(void);
bool ksu_is_su_session_fd(const struct file *filp);
bool ksu_current_has_driver_fd(void);
int ksu_supercall_install_fd_async(int __user *outp);
int ksu_supercall_install_mgr_fd_async(void);

void ksu_supercalls_init(void);
void ksu_supercalls_exit(void);
#endif // __KSU_H_SUPERCALL
