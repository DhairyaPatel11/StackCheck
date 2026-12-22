/* The two calls that create tasks, declared as FreeRTOS and CMSIS-RTOS do. */
/* Written out, so that no path of the compiler gets into the debug information. */
typedef __UINT8_TYPE__ uint8_t;
typedef __UINT16_TYPE__ uint16_t;
typedef __UINT32_TYPE__ uint32_t;
typedef __UINTPTR_TYPE__ uintptr_t;

typedef void (*TaskFunction_t)(void *);

typedef struct {
    const char *name;
    uint32_t attr_bits;
    void *cb_mem;
    uint32_t cb_size;
    void *stack_mem;
    uint32_t stack_size;
    int priority;
} osThreadAttr_t;

/* `depth` is in words of 4 bytes. */
int xTaskCreate(TaskFunction_t code, const char *name, uint16_t depth,
                void *argument, uint32_t priority, void **handle);

/* `stack_size` is in bytes. */
void *osThreadNew(TaskFunction_t code, void *argument, const osThreadAttr_t *attributes);
