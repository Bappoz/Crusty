#include <stdio.h>
#include <stdlib.h>
int main(){int a[5]; int i; for(i=4;i>=0;i--) a[i]=i*3; int s=0; for(i=0;i<5;i++) s+=a[i]; printf("%d\n",s); return 0;}