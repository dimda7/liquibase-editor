#define _WIN32_WINNT 0x0601
#include <winsock2.h>
#include <windows.h>
#include <bcrypt.h>
#include <limits.h>
#include <stdint.h>
#include <string.h>

/* Define both the COFF function symbol and the import pointer locally, so
   the linker never needs to load the newer Windows import library entries. */
#define COMPAT_SYMBOL(name, result, convention, args)                           \
    result convention win7_##name args __asm__(#name);                          \
    __typeof__(&win7_##name) const __imp_##name = win7_##name;                   \
    result convention win7_##name args

COMPAT_SYMBOL(GetSystemTimePreciseAsFileTime, void, WINAPI, (FILETIME *time))
{
    GetSystemTimeAsFileTime(time);
}

COMPAT_SYMBOL(ProcessPrng, BOOL, WINAPI, (PBYTE buffer, SIZE_T size))
{
    while (size != 0) {
        ULONG chunk = size > ULONG_MAX ? ULONG_MAX : (ULONG)size;
        if (BCryptGenRandom(NULL, buffer, chunk, BCRYPT_USE_SYSTEM_PREFERRED_RNG) < 0) {
            return FALSE;
        }
        buffer += chunk;
        size -= chunk;
    }
    return TRUE;
}

COMPAT_SYMBOL(GetHostNameW, int, WSAAPI, (PWSTR name, int capacity))
{
    if (name == NULL || capacity <= 0) {
        WSASetLastError(WSAEFAULT);
        return SOCKET_ERROR;
    }

    DWORD size = (DWORD)capacity;
    if (GetComputerNameExW(ComputerNameDnsHostname, name, &size)) {
        return 0;
    }
    WSASetLastError(GetLastError() == ERROR_MORE_DATA ? WSAEFAULT : WSAENETDOWN);
    return SOCKET_ERROR;
}

struct address_waiter {
    volatile void *address;
    CONDITION_VARIABLE condition;
    BOOL notified;
    struct address_waiter *next;
};

static SRWLOCK waiters_lock = SRWLOCK_INIT;
static struct address_waiter *waiters;

static BOOL address_matches(volatile void *address, const void *expected, SIZE_T size)
{
    uint64_t actual;
    switch (size) {
    case 1:
        actual = __atomic_load_n((volatile uint8_t *)address, __ATOMIC_RELAXED);
        break;
    case 2:
        actual = __atomic_load_n((volatile uint16_t *)address, __ATOMIC_RELAXED);
        break;
    case 4:
        actual = __atomic_load_n((volatile uint32_t *)address, __ATOMIC_RELAXED);
        break;
    case 8:
        actual = __atomic_load_n((volatile uint64_t *)address, __ATOMIC_RELAXED);
        break;
    default:
        return FALSE;
    }
    /* The Windows x64 target is little-endian. */
    return memcmp(&actual, expected, size) == 0;
}

COMPAT_SYMBOL(WaitOnAddress, BOOL, WINAPI,
              (volatile void *address, void *expected, SIZE_T size, DWORD milliseconds))
{
    if (size != 1 && size != 2 && size != 4 && size != 8) {
        SetLastError(ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    /* Use the same lock for checking the value, registering, and waking.
       SleepConditionVariableSRW releases the lock atomically when waiting. */
    AcquireSRWLockExclusive(&waiters_lock);
    if (!address_matches(address, expected, size)) {
        ReleaseSRWLockExclusive(&waiters_lock);
        return TRUE;
    }

    struct address_waiter waiter = {address, CONDITION_VARIABLE_INIT, FALSE, NULL};
    struct address_waiter **entry = &waiters;
    while (*entry != NULL) {
        entry = &(*entry)->next;
    }
    *entry = &waiter;

    BOOL result = SleepConditionVariableSRW(&waiter.condition, &waiters_lock, milliseconds, 0);
    DWORD error = result ? ERROR_SUCCESS : GetLastError();

    entry = &waiters;
    while (*entry != &waiter) {
        entry = &(*entry)->next;
    }
    *entry = waiter.next;
    ReleaseSRWLockExclusive(&waiters_lock);
    if (!result) {
        SetLastError(error);
    }
    return result;
}

static void wake_address(void *address, BOOL wake_all)
{
    AcquireSRWLockExclusive(&waiters_lock);
    for (struct address_waiter *waiter = waiters; waiter != NULL; waiter = waiter->next) {
        if (waiter->address == address && !waiter->notified) {
            waiter->notified = TRUE;
            WakeConditionVariable(&waiter->condition);
            if (!wake_all) {
                break;
            }
        }
    }
    ReleaseSRWLockExclusive(&waiters_lock);
}

COMPAT_SYMBOL(WakeByAddressSingle, void, WINAPI, (void *address))
{
    wake_address(address, FALSE);
}

COMPAT_SYMBOL(WakeByAddressAll, void, WINAPI, (void *address))
{
    wake_address(address, TRUE);
}
